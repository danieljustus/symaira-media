//! Direct book sources speaking EAPI (D93). The operator configures domain and account; nothing
//! is shipped, no service is named and the feature stays off until a source is enabled. The
//! password lives in the secret store as `eapi:<id>:password` and is redacted from every message
//! that leaves this module, like the API keys of the indexers (R22).
//!
//! Protocol (docs/plans/2026-12-01-direktquellen-eapi.md): a login sets the cookies
//! `remix_userid`/`remix_userkey`; search and book detail answer JSON; `dl` leads to a file link
//! that is resolved fresh at the grab because it expires. An HTML answer where a book file should
//! be is an anti-bot page and is dropped, never worked around (R35).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use symmedia_domain::decision::Candidate;

use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::indexers::{CallError, Closed, Wish};
use crate::net::{Body, Reply, Request};
use crate::rules::ReleaseMeta;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Seconds of a UTC day; the source's own quota resets at 00:00 UTC.
pub const DAY: i64 = 86_400;
/// Books stay far below `net::MAX_BODY`; a larger answer is refused.
const MAX_FILE: usize = 200 * 1024 * 1024;
/// Cached sessions are reused until they expire or the source rejects them (#56).
const SESSION_TTL: std::time::Duration = std::time::Duration::from_secs(6 * 3600);
const DOMAINS_TTL: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Default cooldown after a login rate limit without `Retry-After` (15 minutes).
const RATE_LIMIT_PAUSE: i64 = 15 * 60;
/// Additional attempts on a transient 502/503/504, rotating over `contentAvailable` domains.
const TRANSIENT_RETRIES: usize = 3;

fn next_day(now: i64) -> i64 {
    (now.div_euclid(DAY) + 1) * DAY
}

fn secret_name(id: i64) -> String {
    format!("eapi:{id}:password")
}

/// One configured direct source. The password never appears here, only `has_password`.
#[derive(Clone, Debug, Serialize)]
pub struct Source {
    pub id: i64,
    pub label: String,
    pub domain: String,
    pub username: String,
    pub enabled: bool,
    pub paused_until: Option<i64>,
    pub pause_reason: Option<String>,
    pub quota_used: Option<i64>,
    pub quota_limit: Option<i64>,
    pub quota_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_ok_at: Option<i64>,
    pub has_password: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SourceInput {
    pub label: String,
    pub domain: String,
    pub username: String,
    /// Absent: keep the stored password; empty: remove it.
    pub password: Option<String>,
    #[serde(default)]
    pub enabled: bool,
}

const COLUMNS: &str = "s.id, s.label, s.domain, s.username, s.enabled, s.paused_until,
    s.pause_reason, s.quota_used, s.quota_limit, s.quota_at, s.last_error, s.last_ok_at,
    EXISTS (SELECT 1 FROM secret WHERE name = 'eapi:' || s.id || ':password')";

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Source> {
    Ok(Source {
        id: r.get(0)?,
        label: r.get(1)?,
        domain: r.get(2)?,
        username: r.get(3)?,
        enabled: r.get(4)?,
        paused_until: r.get(5)?,
        pause_reason: r.get(6)?,
        quota_used: r.get(7)?,
        quota_limit: r.get(8)?,
        quota_at: r.get(9)?,
        last_error: r.get(10)?,
        last_ok_at: r.get(11)?,
        has_password: r.get(12)?,
    })
}

impl Store {
    pub fn eapi_sources(&self) -> Result<Vec<Source>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {COLUMNS} FROM eapi_source s ORDER BY s.label"
        ))?;
        let rows = stmt.query_map([], from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn eapi_source(&self, id: i64) -> Result<Option<Source>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM eapi_source s WHERE s.id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// `Err(())` when the label is taken.
    pub fn save_eapi_source(
        &self,
        id: Option<i64>,
        source: &SourceInput,
    ) -> Result<Result<i64, ()>, StoreError> {
        let result = match id {
            None => self
                .conn()
                .execute(
                    "INSERT INTO eapi_source (label, domain, username, enabled, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        source.label,
                        source.domain,
                        source.username,
                        source.enabled,
                        auth::now()
                    ],
                )
                .map(|_| self.conn().last_insert_rowid()),
            Some(id) => self
                .conn()
                .execute(
                    // Enabling clears a pause: a person asked for this source again.
                    "UPDATE eapi_source SET label = ?2, domain = ?3, username = ?4, enabled = ?5,
                     paused_until = CASE WHEN ?5 THEN NULL END,
                     pause_reason = CASE WHEN ?5 THEN NULL END
                     WHERE id = ?1",
                    params![
                        id,
                        source.label,
                        source.domain,
                        source.username,
                        source.enabled
                    ],
                )
                .map(|_| id),
        };
        let id = match result {
            Ok(id) => id,
            Err(e) if crate::invitations::is_unique_violation(&e) => return Ok(Err(())),
            Err(e) => return Err(e.into()),
        };
        match source.password.as_deref().map(str::trim) {
            Some("") => self.delete_secret(&secret_name(id))?,
            Some(password) => self.put_secret(&secret_name(id), password.as_bytes())?,
            None => {}
        }
        Ok(Ok(id))
    }

    pub fn delete_eapi_source(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_secret(&secret_name(id))?;
        Ok(self
            .conn()
            .execute("DELETE FROM eapi_source WHERE id = ?1", [id])?
            == 1)
    }

    pub fn eapi_password(&self, id: i64) -> Result<Option<String>, StoreError> {
        Ok(self
            .get_secret(&secret_name(id))?
            .map(|b| String::from_utf8_lossy(&b).into_owned()))
    }

    pub fn pause_eapi_source(&self, id: i64, until: i64, reason: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE eapi_source SET paused_until = ?2, pause_reason = ?3 WHERE id = ?1",
            params![id, until, reason],
        )?;
        Ok(())
    }

    fn eapi_outcome(&self, id: i64, error: Option<&str>, now: i64) -> Result<(), StoreError> {
        match error {
            Some(e) => self.conn().execute(
                "UPDATE eapi_source SET last_error = ?2 WHERE id = ?1",
                params![id, e],
            )?,
            None => self.conn().execute(
                "UPDATE eapi_source SET last_error = NULL, last_ok_at = ?2 WHERE id = ?1",
                params![id, now],
            )?,
        };
        Ok(())
    }

    fn save_quota(&self, id: i64, used: i64, limit: i64, now: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE eapi_source SET quota_used = ?2, quota_limit = ?3, quota_at = ?4 WHERE id = ?1",
            params![id, used, limit, now],
        )?;
        Ok(())
    }
}

/// Why a source was not asked.
pub fn gate(source: &Source, now: i64) -> Result<(), Closed> {
    if !source.enabled {
        return Err(Closed {
            reason: "disabled".into(),
            until: None,
        });
    }
    if let Some(until) = source.paused_until.filter(|&u| u > now) {
        return Err(Closed {
            reason: source
                .pause_reason
                .clone()
                .unwrap_or_else(|| "paused".into()),
            until: Some(until),
        });
    }
    if let (Some(used), Some(limit)) = (source.quota_used, source.quota_limit)
        && limit > 0
        && used >= limit
    {
        return Err(Closed {
            reason: format!("quota_reached ({used}/{limit})"),
            until: Some(next_day(now)),
        });
    }
    Ok(())
}

/// One book of a source.
#[derive(Clone, Debug, Serialize)]
pub struct Book {
    pub id: String,
    pub hash: String,
    pub title: String,
    pub author: String,
    pub year: Option<i64>,
    pub extension: String,
    pub size: Option<u64>,
    /// The link the detail names; the file link behind it expires, so it is resolved at the grab.
    pub dl: Option<String>,
    pub language: Option<String>,
}

impl Book {
    fn parse(value: &Value) -> Option<Self> {
        let text = |k: &str| {
            value
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned()
        };
        let id = match value.get("id")? {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return None,
        };
        Some(Self {
            id,
            hash: text("hash"),
            title: text("title"),
            author: text("author"),
            year: value.get("year").and_then(Value::as_i64),
            extension: text("extension").to_ascii_lowercase(),
            size: value
                .get("filesize")
                .and_then(Value::as_u64)
                .or_else(|| value.get("filesize").and_then(Value::as_str)?.parse().ok()),
            dl: value
                .get("dl")
                .and_then(Value::as_str)
                .filter(|d| !d.is_empty())
                .map(str::to_owned),
            language: value
                .get("language")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

type SessionKey = (i64, String);
type CachedSession = (String, std::time::Instant, Vec<(String, String)>);

/// Sessions and `contentAvailable` domains cached per source on one server instance (#56).
#[derive(Default)]
pub(crate) struct Runtime {
    sessions: std::sync::Mutex<std::collections::HashMap<SessionKey, CachedSession>>,
    domains: std::sync::Mutex<std::collections::HashMap<i64, (std::time::Instant, Vec<String>)>>,
}

impl Runtime {
    fn session(&self, id: i64, base: &str, username: &str) -> Option<Vec<(String, String)>> {
        let map = self.sessions.lock().ok()?;
        let (user, at, cookies) = map.get(&(id, base.to_owned()))?;
        if user != username || at.elapsed() >= SESSION_TTL {
            return None;
        }
        Some(cookies.clone())
    }

    fn put_session(&self, id: i64, base: &str, username: &str, cookies: Vec<(String, String)>) {
        if let Ok(mut map) = self.sessions.lock() {
            map.insert(
                (id, base.to_owned()),
                (username.to_owned(), std::time::Instant::now(), cookies),
            );
        }
    }

    fn drop_session(&self, id: i64, base: &str) {
        if let Ok(mut map) = self.sessions.lock() {
            map.remove(&(id, base.to_owned()));
        }
    }

    fn domains(&self, id: i64) -> Option<Vec<String>> {
        let map = self.domains.lock().ok()?;
        let (at, domains) = map.get(&id)?;
        (at.elapsed() < DOMAINS_TTL).then(|| domains.clone())
    }

    fn put_domains(&self, id: i64, domains: Vec<String>) {
        if let Ok(mut map) = self.domains.lock() {
            map.insert(id, (std::time::Instant::now(), domains));
        }
    }
}

struct CachedCookies(Vec<(String, String)>);

impl From<Option<Vec<(String, String)>>> for CachedCookies {
    fn from(value: Option<Vec<(String, String)>>) -> Self {
        Self(value.unwrap_or_default())
    }
}

/// One signed-in session. Cookies are carried explicitly because `Net` keeps none; they are
/// cached per source and base URL so searches and grabs share a session (#56).
pub struct Client<'a> {
    state: &'a AppState,
    pub source: Source,
    email: String,
    password: String,
    cookies: Vec<(String, String)>,
    /// Base URL this client's cookies belong to; moves to an alternative domain on 502/503.
    base: String,
    domains: Vec<String>,
    rate_limited: bool,
}

impl<'a> Client<'a> {
    pub fn new(state: &'a AppState, source: Source, email: String, password: String) -> Self {
        let base = source.domain.trim_end_matches('/').to_owned();
        let cookies: CachedCookies = state.eapi().session(source.id, &base, &email).into();
        Self {
            state,
            source,
            email,
            password,
            cookies: cookies.0,
            base,
            domains: Vec::new(),
            rate_limited: false,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.trim_end_matches('/'))
    }

    fn cookie_header(&self) -> Option<String> {
        (!self.cookies.is_empty()).then(|| {
            self.cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    fn remember_session(&self) {
        if self.cookies.is_empty() {
            self.state.eapi().drop_session(self.source.id, &self.base);
        } else {
            self.state.eapi().put_session(
                self.source.id,
                &self.base,
                &self.email,
                self.cookies.clone(),
            );
        }
    }

    fn switch_base(&mut self, base: &str) {
        let base = base.trim_end_matches('/');
        if self.base == base {
            return;
        }
        self.base = base.to_owned();
        self.cookies = self
            .state
            .eapi()
            .session(self.source.id, &self.base, &self.email)
            .unwrap_or_default();
    }

    /// Sends one request with the session's cookies and keeps new ones. Cookies only go to the
    /// base URL of this session, never to another origin.
    fn send(&mut self, request: Request) -> Result<Reply, String> {
        let cookie = self.cookie_header();
        let reply = match cookie {
            Some(cookie) => self.state.net().send(request.header("cookie", cookie)),
            None => self.state.net().send(request),
        }
        .map_err(|e| e.to_string())?;
        self.store_cookies(&reply);
        Ok(reply)
    }

    fn store_cookies(&mut self, reply: &Reply) {
        let mut changed = false;
        for (name, value) in &reply.headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let Some((key, rest)) = value.split_once('=') else {
                continue;
            };
            let value = rest.split(';').next().unwrap_or_default().trim().to_owned();
            let key = key.trim().to_owned();
            match self.cookies.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => self.cookies.push((key, value)),
            }
            changed = true;
        }
        if changed {
            self.remember_session();
        }
    }

    pub fn login(&mut self) -> Result<(), String> {
        self.login_inner().map_err(|(e, _)| e)
    }

    /// `Err((message, transient))`: `transient` is only true for a 502/503/504 on the sign-in
    /// endpoint itself. Rate limits and credential errors are never retried in a loop (#56).
    fn login_inner(&mut self) -> Result<(), (String, bool)> {
        // A source already cooling down from a rate limit stays closed until its pause ends
        // (or a person re-enables it in settings, which clears the pause).
        let paused = self
            .state
            .with_store(|s| s.eapi_source(self.source.id))
            .ok()
            .and_then(Result::ok)
            .flatten()
            .and_then(|s| s.paused_until.filter(|&u| u > auth::now()));
        if let Some(until) = paused {
            self.rate_limited = true;
            return Err((format!("login paused until {until} (cooldown)"), false));
        }

        let request = Request::post(
            self.url("/eapi/user/login"),
            Body::Form(vec![
                ("email".into(), self.email.clone()),
                ("password".into(), self.password.clone()),
            ]),
        );
        let reply = self
            .state
            .net()
            .send(request)
            .map_err(|e| (self.redact(&e.to_string()), false))?;
        if reply.status == 429 {
            let message = "HTTP 429: rate limit".to_owned();
            let reason = self.rate_limit_pause(&reply, &message);
            return Err((reason, false));
        }
        let parsed: Option<Value> = serde_json::from_slice(&reply.body).ok();
        if let Some(p) = parsed.as_ref()
            && is_rate_limit_json(p)
            && (reply.status == 400 || p.get("success").and_then(Value::as_i64) == Some(0))
        {
            let message = self.redact(&error_text(
                parsed.as_ref().unwrap(),
                "Too many logins. Try again later.",
            ));
            let reason = self.rate_limit_pause(&reply, &message);
            return Err((reason, false));
        }
        if reply.status == 401 || reply.status == 403 {
            return Err(("credentials rejected".into(), false));
        }
        if matches!(reply.status, 502..=504) {
            return Err((format!("HTTP {}", reply.status), true));
        }
        if !(200..300).contains(&reply.status) {
            return Err((format!("HTTP {}", reply.status), false));
        }
        self.cookies.clear();
        for (name, value) in &reply.headers {
            if name.eq_ignore_ascii_case("set-cookie")
                && let Some((key, rest)) = value.split_once('=')
            {
                self.cookies.push((
                    key.trim().to_owned(),
                    rest.split(';').next().unwrap_or_default().trim().to_owned(),
                ));
            }
        }
        let value: Value = serde_json::from_slice(&reply.body)
            .map_err(|_| ("the sign-in answered no JSON".to_owned(), false))?;
        if value.get("success").and_then(Value::as_i64) != Some(1) {
            return Err((
                self.redact(&error_text(&value, "the sign-in was rejected")),
                false,
            ));
        }
        // Servers that only name the session in the body: use it like a cookie.
        if self.cookie_header().is_none()
            && let Some(user) = value.get("user")
        {
            let key = user.get("remix_userkey").and_then(Value::as_str);
            let id = user.get("id").map(|i| i.to_string());
            if let Some(key) = key {
                self.cookies.push(("remix_userkey".into(), key.to_owned()));
            }
            if let Some(id) = id {
                self.cookies.push(("remix_userid".into(), id));
            }
        }
        if self.cookie_header().is_none() {
            return Err(("the sign-in set no session".into(), false));
        }
        self.remember_session();
        Ok(())
    }

    /// Records a provider cooldown in `eapi_source` so every later search, grab and test skips
    /// the source until `until`, instead of logging in again right away (#56).
    fn rate_limit_pause(&mut self, reply: &Reply, message: &str) -> String {
        let retry_after = reply
            .header("retry-after")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|&s| s > 0)
            .map(|s| s.min(DAY));
        let wait = retry_after.unwrap_or(RATE_LIMIT_PAUSE);
        let now = auth::now();
        let until = now + wait;
        let message = self.redact(message);
        let reason = format!("rate_limited ({message})");
        self.rate_limited = true;
        let _ = self
            .state
            .with_store(|s| s.pause_eapi_source(self.source.id, until, &reason));
        let _ = self
            .state
            .with_store(|s| s.eapi_outcome(self.source.id, Some(&reason), now));
        self.source.paused_until = Some(until);
        self.source.pause_reason = Some(reason.clone());
        reason
    }

    fn redact(&self, text: &str) -> String {
        crate::indexers::redact(text, Some(&self.password), "***")
    }

    /// One JSON call; a lost session signs in once, transient 502/503/504 rotate over the
    /// source's `contentAvailable` domains with a short backoff (#56).
    fn call(&mut self, build: impl Fn(&Self) -> Request) -> Result<Value, String> {
        let mut left = TRANSIENT_RETRIES;
        let mut tried: Vec<String> = Vec::new();
        loop {
            tried.push(self.base.clone());
            match self.call_once(&build) {
                Ok(value) => return Ok(value),
                Err((_, true)) if left > 0 && !self.rate_limited => {
                    left -= 1;
                    self.ensure_domains();
                    let mut candidates = Vec::with_capacity(self.domains.len() + 1);
                    candidates.push(self.source.domain.clone());
                    candidates.extend(self.domains.clone());
                    let next = candidates
                        .iter()
                        .map(|d| d.trim_end_matches('/'))
                        .find(|d| *d != self.base && !tried.contains(&d.to_string()));
                    if let Some(next) = next {
                        self.switch_base(next);
                    }
                    std::thread::sleep(retry_backoff(TRANSIENT_RETRIES - left));
                }
                Err((message, _)) => return Err(message),
            }
        }
    }

    fn call_once(&mut self, build: &dyn Fn(&Self) -> Request) -> Result<Value, (String, bool)> {
        for attempt in 0..2 {
            if self.cookie_header().is_none() {
                self.login_inner()?;
            }
            let reply = self
                .send(build(self))
                .map_err(|e| (self.redact(&e.to_string()), true))?;
            if reply.status == 401 || reply.status == 403 {
                self.cookies.clear();
                self.remember_session();
                if attempt == 0 {
                    continue;
                }
                return Err((format!("HTTP {}", reply.status), false));
            }
            if matches!(reply.status, 502..=504) {
                return Err((format!("HTTP {}", reply.status), true));
            }
            if !(200..300).contains(&reply.status) {
                return Err((format!("HTTP {}", reply.status), false));
            }
            let value: Value = serde_json::from_slice(&reply.body)
                .map_err(|_| ("the answer is not JSON".to_owned(), false))?;
            if value.get("success").and_then(Value::as_i64) == Some(1) {
                return Ok(value);
            }
            let message = self.redact(&error_text(&value, "the source refused the request"));
            if is_rate_limit_json(&value) {
                let reason = self.rate_limit_pause(&reply, &message);
                return Err((reason, false));
            }
            if attempt == 0 && is_auth_error(&message) {
                self.cookies.clear();
                self.remember_session();
                continue;
            }
            return Err((message, false));
        }
        Err(("the session expired".into(), false))
    }

    /// `GET /eapi/info/domains`: the source answers without an account.
    pub fn health(state: &AppState, source: &Source) -> Result<usize, String> {
        let url = format!("{}/eapi/info/domains", source.domain.trim_end_matches('/'));
        let reply = state
            .net()
            .send(Request::get(url))
            .map_err(|e| e.to_string())?;
        if !(200..300).contains(&reply.status) {
            return Err(format!("HTTP {}", reply.status));
        }
        let value: Value =
            serde_json::from_slice(&reply.body).map_err(|_| "the answer is not JSON".to_owned())?;
        if value.get("success").and_then(Value::as_i64) != Some(1) {
            return Err(error_text(&value, "the source refused the check"));
        }
        Ok(value
            .get("domains")
            .and_then(Value::as_array)
            .map_or(0, Vec::len))
    }

    /// Alternative domains from `/eapi/info/domains` with `contentAvailable != false`. Only
    /// fetched when needed and cached briefly per source.
    fn ensure_domains(&mut self) {
        if !self.domains.is_empty() {
            return;
        }
        if let Some(cached) = self.state.eapi().domains(self.source.id) {
            self.domains = cached;
            return;
        }
        let mut origins = vec![
            self.base.clone(),
            self.source.domain.trim_end_matches('/').to_owned(),
        ];
        origins.dedup();
        for origin in origins {
            let reply = self
                .state
                .net()
                .send(Request::get(format!("{origin}/eapi/info/domains")));
            let Ok(reply) = reply else { continue };
            if !(200..300).contains(&reply.status) {
                continue;
            }
            let Ok(value) = serde_json::from_slice::<Value>(&reply.body) else {
                continue;
            };
            if value.get("success").and_then(Value::as_i64) != Some(1) {
                continue;
            }
            let list = parse_domains(&value);
            self.state.eapi().put_domains(self.source.id, list.clone());
            self.domains = list;
            return;
        }
    }

    /// Search hits; `extension` is `epub` or `pdf`.
    pub fn search(&mut self, text: &str, extension: &str) -> Result<Vec<Book>, String> {
        let value = self.call(|c| {
            Request::post(
                c.url("/eapi/book/search"),
                Body::Form(vec![
                    ("message".into(), text.to_owned()),
                    ("page".into(), "1".into()),
                    ("limit".into(), "20".into()),
                    ("extensions[]".into(), extension.to_owned()),
                ]),
            )
        })?;
        Ok(value
            .get("books")
            .and_then(Value::as_array)
            .map(|books| books.iter().filter_map(Book::parse).collect())
            .unwrap_or_default())
    }

    /// The book with a fresh `dl` link.
    pub fn book(&mut self, id: &str, hash: &str) -> Result<Book, String> {
        let path = format!("/eapi/book/{id}/{hash}");
        let value = self.call(|c| Request::get(c.url(&path)))?;
        value
            .get("book")
            .and_then(Book::parse)
            .ok_or_else(|| "the answer names no book".into())
    }

    /// The file link behind `dl`: the same host's file route answers it, everything else is used
    /// as given (made absolute against the domain).
    pub fn file_link(&mut self, book: &Book) -> Result<String, String> {
        let Some(dl) = book.dl.clone() else {
            return Err("the book names no file".into());
        };
        let url = absolute(&self.base, &dl);
        if !same_origin(&self.base, &url) || !url.contains("/eapi/book/") || !url.ends_with("/file")
        {
            return Ok(url);
        }
        let path = path_and_query(&url);
        let value = self.call(|c| Request::get(c.url(&path)))?;
        let link = value
            .get("file")
            .and_then(|f| {
                f.get("downloadLink")
                    .or_else(|| value.get("downloadLink"))
                    .or_else(|| f.get("url"))
                    .or_else(|| f.get("link"))
            })
            .or_else(|| value.get("url"))
            .and_then(Value::as_str)
            .filter(|l| !l.is_empty())
            .ok_or("the answer names no download link")?;
        Ok(absolute(&self.base, link))
    }

    /// The file with its name from `Content-Disposition`. An HTML page instead of a file is the
    /// source's anti-bot answer and is refused, not parsed (R35). Transient 502/503/504 on a
    /// source download link (e.g. `/dl/...`) are retried on alternative `contentAvailable`
    /// domains with backoff. Session cookies only go to the session's own origin, never to
    /// third-party download hosts.
    pub fn download(&mut self, link: &str, expected: &str) -> Result<(String, Vec<u8>), String> {
        let mut urls = vec![link.to_owned()];
        let ours = same_origin(&self.base, link) || same_origin(&self.source.domain, link);
        if ours {
            self.ensure_domains();
            let mut origins = vec![
                self.base.clone(),
                self.source.domain.trim_end_matches('/').to_owned(),
            ];
            origins.extend(
                self.domains
                    .iter()
                    .map(|d| d.trim_end_matches('/').to_owned()),
            );
            origins.dedup();
            let suffix = path_and_query(link);
            for origin in origins {
                let candidate = format!("{origin}{suffix}");
                if !urls.contains(&candidate) {
                    urls.push(candidate);
                }
            }
        }
        let tries = if urls.len() > 1 {
            urls.len().min(1 + TRANSIENT_RETRIES)
        } else {
            1 + TRANSIENT_RETRIES
        };
        let mut last_error = String::new();
        for attempt in 0..tries {
            if attempt > 0 {
                std::thread::sleep(retry_backoff(attempt));
            }
            let url = &urls[attempt % urls.len()];
            let allowed = same_origin(&self.base, url)
                || same_origin(&self.source.domain, url)
                || self.domains.iter().any(|d| same_origin(d, url));
            let sent = if allowed {
                let cookie = self.cookie_header();
                match cookie {
                    Some(cookie) => self
                        .state
                        .net()
                        .send(Request::get(url.clone()).header("cookie", cookie)),
                    None => self.state.net().send(Request::get(url.clone())),
                }
                .map_err(|e| e.to_string())
            } else {
                self.state
                    .net()
                    .send(Request::get(url.clone()))
                    .map_err(|e| self.redact(&e.to_string()))
            };
            let reply = match sent {
                Ok(reply) => reply,
                Err(e) => {
                    last_error = e;
                    continue;
                }
            };
            if matches!(reply.status, 502..=504) {
                last_error = format!("HTTP {}", reply.status);
                continue;
            }
            if reply.status != 200 {
                return Err(format!("HTTP {}", reply.status));
            }
            if reply.body.len() > MAX_FILE {
                return Err("the file is too large".into());
            }
            let name = reply
                .header("content-disposition")
                .and_then(file_name)
                .unwrap_or_else(|| format!("book.{expected}"));
            let content_type = reply
                .header("content-type")
                .unwrap_or_default()
                .to_ascii_lowercase();
            if content_type.starts_with("text/html")
                && !name.to_ascii_lowercase().ends_with(".html")
            {
                return Err("the source answered with a web page instead of the file".into());
            }
            return Ok((name, reply.body));
        }
        Err(last_error)
    }

    /// `(used, limit)` from the profile, 0 when the source names neither.
    pub fn quota(&mut self) -> Result<(i64, i64), String> {
        let value = self.call(|c| Request::get(c.url("/eapi/user/profile")))?;
        let user = value.get("user").unwrap_or(&value);
        let number = |keys: &[&str]| -> i64 {
            keys.iter()
                .find_map(|k| {
                    user.get(*k)
                        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
                })
                .unwrap_or(0)
        };
        Ok((
            number(&["downloads_today", "dailyDownloadsCount"]),
            number(&["downloads_limit", "dailyDownloadLimit"]),
        ))
    }
}

fn retry_backoff(attempt: usize) -> std::time::Duration {
    let millis = if cfg!(test) {
        2
    } else {
        (300u64 << attempt.min(3)).min(3000)
    };
    std::time::Duration::from_millis(millis)
}

fn path_and_query(url: &str) -> String {
    let rest = url.find("://").map(|i| &url[i + 3..]).unwrap_or(url);
    match rest.find('/') {
        Some(slash) => rest[slash..].to_owned(),
        None => "/".to_owned(),
    }
}

/// True for provider login/request rate limits like HTTP 400 `{"success":0,"error":"Too many
/// logins #2. Try again later."}` (#56).
fn is_rate_limit_json(value: &Value) -> bool {
    let text = value
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| value.get("message").and_then(Value::as_str))
        .unwrap_or_default()
        .to_ascii_lowercase();
    text.contains("too many logins")
        || text.contains("too many requests")
        || text.contains("rate limit")
        || text.contains("ratelimit")
}

/// Domains of `/eapi/info/domains`: accepts both strings and objects with `domain` and
/// `contentAvailable` (#56). Unavailable domains are skipped.
fn parse_domains(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(list) = value.get("domains").and_then(Value::as_array) else {
        return out;
    };
    for entry in list {
        let raw = match entry {
            Value::String(s) => s.as_str(),
            Value::Object(map) => {
                if map.get("contentAvailable").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                ["domain", "url", "host", "name"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(Value::as_str))
                    .unwrap_or("")
            }
            _ => "",
        };
        let raw = raw.trim().trim_end_matches('/');
        if raw.is_empty() {
            continue;
        }
        let url = if raw.starts_with("http://") || raw.starts_with("https://") {
            raw.to_owned()
        } else {
            format!("https://{raw}")
        };
        if !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

fn error_text(value: &Value, fallback: &str) -> String {
    value
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| value.get("message").and_then(Value::as_str))
        .unwrap_or(fallback)
        .to_owned()
}

fn is_auth_error(message: &str) -> bool {
    let text = message.to_ascii_lowercase();
    text.contains("login")
        || text.contains("sign in")
        || text.contains("anmeld")
        || text.contains("unauthorized")
        || text.contains("session")
        || text.contains("auth")
}

fn absolute(domain: &str, link: &str) -> String {
    if link.starts_with("http://") || link.starts_with("https://") {
        link.to_owned()
    } else {
        format!(
            "{}/{}",
            domain.trim_end_matches('/'),
            link.trim_start_matches('/')
        )
    }
}

fn origin_parts(url: &str) -> Option<(&str, &str, u16)> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else {
        ("http", url.strip_prefix("http://")?)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (addr, tail) = inner.split_once(']')?;
        let port = match tail {
            "" => default_port,
            t => t.strip_prefix(':')?.parse::<u16>().ok()?,
        };
        (addr, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, p.parse::<u16>().ok()?)
    } else {
        (authority, default_port)
    };
    (!host.is_empty()).then_some((scheme, host, port))
}

fn same_origin(a: &str, b: &str) -> bool {
    match (origin_parts(a), origin_parts(b)) {
        (Some((sa, ha, pa)), Some((sb, hb, pb))) => {
            sa == sb && ha.eq_ignore_ascii_case(hb) && pa == pb
        }
        _ => false,
    }
}

/// `filename="x.epub"` or `filename*=UTF-8''x.epub`.
fn file_name(header: &str) -> Option<String> {
    let part = header
        .split(';')
        .map(str::trim)
        .find(|p| p.starts_with("filename"))?;
    let (_, value) = part.split_once('=')?;
    let value = value.trim().trim_matches('"');
    let value = value.rsplit("''").next().unwrap_or(value);
    let value = value.rsplit(['/', '\\']).next().unwrap_or(value);
    (!value.is_empty()).then(|| value.to_owned())
}

// HTTP --------------------------------------------------------------------------------------

fn validate(input: &mut SourceInput) -> Result<(), ApiError> {
    input.label = input.label.trim().to_owned();
    input.domain = input.domain.trim().trim_end_matches('/').to_owned();
    input.username = input.username.trim().to_owned();
    if input.label.is_empty() || input.label.chars().count() > 80 {
        return Err(ApiError::invalid("label must have 1 to 80 characters"));
    }
    if !(input.domain.starts_with("http://") || input.domain.starts_with("https://"))
        || input.domain.len() > 500
    {
        return Err(ApiError::invalid("domain must be an http or https address"));
    }
    if input.username.is_empty() || input.username.chars().count() > 200 {
        return Err(ApiError::invalid("username must have 1 to 200 characters"));
    }
    if input.password.as_ref().is_some_and(|p| p.len() > 500) {
        return Err(ApiError::invalid("password is too long"));
    }
    Ok(())
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let sources = state
        .with_store(|s| s.eapi_sources())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "sources": sources })))
}

async fn save(
    state: AppState,
    id: Option<i64>,
    mut input: SourceInput,
) -> Result<Source, ApiError> {
    validate(&mut input)?;
    let saved = state
        .with_store(|s| s.save_eapi_source(id, &input))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("label_taken", "this label is already in use"))?;
    state
        .with_store(|s| s.eapi_source(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    JsonBody(input): JsonBody<SourceInput>,
) -> Result<Response, ApiError> {
    let source = save(state, None, input).await?;
    Ok((StatusCode::CREATED, api::ok(json!({ "source": source }))).into_response())
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(input): JsonBody<SourceInput>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    state
        .with_store(|s| s.eapi_source(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let source = save(state, Some(id), input).await?;
    Ok(api::ok(json!({ "source": source })))
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    state
        .with_store(|s| s.delete_eapi_source(id))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/eapi-sources/{id}/test`: health, sign-in and quota, without a secret in the
/// answer.
pub(crate) async fn test(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let (source, password) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok((s.eapi_source(id)?, s.eapi_password(id)?))
        })?
        .map_err(ApiError::internal)?;
    let source = source.ok_or_else(ApiError::not_found)?;
    let Some(password) = password else {
        return Ok(api::ok(
            json!({ "ok": false, "reason": "no password stored" }),
        ));
    };
    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<(usize, i64, i64), String> {
        let domains = Client::health(&worker, &source)?;
        let mut client = Client::new(&worker, source.clone(), source.username.clone(), password);
        client.login()?;
        let (used, limit) = client.quota()?;
        Ok((domains, used, limit))
    })
    .await
    .map_err(ApiError::internal)?;
    let now = auth::now();
    match result {
        Ok((domains, used, limit)) => {
            let _ = state.with_store(|s| {
                s.save_quota(id, used, limit, now)?;
                s.eapi_outcome(id, None, now)
            });
            Ok(api::ok(json!({
                "ok": true,
                "domains": domains,
                "quota_used": used,
                "quota_limit": limit,
            })))
        }
        Err(reason) => {
            let _ = state.with_store(|s| s.eapi_outcome(id, Some(&reason), now));
            Ok(api::ok(json!({ "ok": false, "reason": reason })))
        }
    }
}

// Book wishes -------------------------------------------------------------------------------

/// What one source did for a wish, for the search report.
#[derive(Clone, Debug, Serialize)]
pub struct SourceRun {
    pub source_id: i64,
    pub label: String,
    pub outcome: &'static str,
    pub reason: Option<String>,
    pub until: Option<i64>,
    pub items: usize,
}

/// Free text of a book wish: the surname of the first author and the title.
fn wish_text(wish: &Wish) -> String {
    let surname = wish
        .authors
        .first()
        .and_then(|a| a.split(',').next())
        .and_then(|a| a.split_whitespace().last())
        .unwrap_or_default();
    format!("{surname} {}", wish.name).trim().to_owned()
}

/// The language word the book decision understands, so a required language holds.
fn language_word(language: Option<&str>) -> Option<&'static str> {
    match language?.trim().to_ascii_lowercase().as_str() {
        "german" | "deutsch" | "de" | "ger" => Some("German"),
        "english" | "en" | "eng" => Some("English"),
        _ => None,
    }
}

/// `Franz Kafka - Die Verwandlung.epub German`: the title run, the surname and the container
/// that the book decision reads.
fn candidate_name(book: &Book) -> String {
    let author = book.author.trim();
    let mut name = if author.is_empty() {
        format!("{}.{}", book.title.trim(), book.extension)
    } else {
        format!("{author} - {}.{}", book.title.trim(), book.extension)
    };
    if let Some(word) = language_word(book.language.as_deref()) {
        name = format!("{name} {word}");
    }
    name
}

/// Searches every enabled source for one book wish. E-Books only (`epub`, then `pdf`); an
/// audiobook wish stays with the indexers. Blocking.
pub fn candidates(
    state: &AppState,
    wish: &Wish,
) -> (Vec<SourceRun>, Vec<(Candidate, ReleaseMeta)>) {
    let now = auth::now();
    let sources = match state.with_store(|s| s.eapi_sources()) {
        Ok(Ok(sources)) => sources,
        Ok(Err(e)) => {
            let _ =
                symaira_core_log::default_logger().warn(format!("direct sources unavailable: {e}"));
            return (Vec::new(), Vec::new());
        }
        Err(e) => {
            let _ = symaira_core_log::default_logger()
                .warn(format!("direct sources unavailable: {}", e.message()));
            return (Vec::new(), Vec::new());
        }
    };
    let text = wish_text(wish);
    let mut runs = Vec::new();
    let mut found = Vec::new();
    for source in sources {
        let run =
            |outcome: &'static str, reason: Option<String>, until: Option<i64>, items| SourceRun {
                source_id: source.id,
                label: source.label.clone(),
                outcome,
                reason,
                until,
                items,
            };
        if let Err(closed) = gate(&source, now) {
            runs.push(run("skipped", Some(closed.reason), closed.until, 0));
            continue;
        }
        let password = match state.with_store(|s| s.eapi_password(source.id)) {
            Ok(Ok(Some(password))) => password,
            _ => {
                runs.push(run("failed", Some("no password stored".into()), None, 0));
                continue;
            }
        };
        let mut client = Client::new(state, source.clone(), source.username.clone(), password);
        let mut books = Vec::new();
        let mut error = None;
        for extension in ["epub", "pdf"] {
            match client.search(&text, extension) {
                Ok(hits) => {
                    error = None;
                    books = hits
                        .into_iter()
                        .filter(|b| b.extension == extension)
                        .collect();
                    if !books.is_empty() {
                        break;
                    }
                }
                Err(e) => {
                    error = Some(e);
                    if client.rate_limited {
                        break;
                    }
                }
            }
        }
        match error {
            Some(reason) if client.rate_limited => {
                runs.push(run("skipped", Some(reason), client.source.paused_until, 0));
            }
            Some(reason) => {
                let _ = state.with_store(|s| s.eapi_outcome(source.id, Some(&reason), now));
                runs.push(run("failed", Some(reason), None, 0));
            }
            None => {
                let _ = state.with_store(|s| s.eapi_outcome(source.id, None, now));
                runs.push(run("ok", None, None, books.len()));
                for book in books {
                    found.push((
                        Candidate {
                            name: candidate_name(&book),
                            indexer: source.label.clone(),
                            size_mb: book.size.map(|s| s / (1024 * 1024)),
                            id_match: false,
                            default_language: None,
                        },
                        ReleaseMeta {
                            indexer_id: None,
                            eapi_source_id: Some(source.id),
                            protocol: Some("eapi".into()),
                            guid: Some(format!("{}/{}", book.id, book.hash)),
                            link: None,
                        },
                    ));
                }
            }
        }
    }
    (runs, found)
}

// Grab --------------------------------------------------------------------------------------

/// Downloads the chosen book into a temporary file and imports it through the same way as a
/// usenet or torrent download. Blocking; the quota is checked before anything is fetched.
pub fn grab(state: &AppState, decision_id: i64) -> Result<i64, CallError> {
    let now = auth::now();
    type Decision = (Option<i64>, Option<i64>, Option<String>, String);
    type Found = Option<(Source, Option<i64>, Option<String>, String)>;
    let (source, wanted, guid, name) = state
        .with_store(|s| -> Result<Found, StoreError> {
            let row: Option<Decision> = s
                .conn()
                .query_row(
                    "SELECT wanted_id, eapi_source_id, guid, name FROM release_decision
                     WHERE id = ?1",
                    [decision_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((wanted, Some(source_id), guid, name)) = row else {
                return Ok(None);
            };
            Ok(s.eapi_source(source_id)?
                .map(|source| (source, wanted, guid, name)))
        })
        .map_err(|e| CallError::Failed(e.message().to_owned()))?
        .map_err(|e| CallError::Failed(e.to_string()))?
        .ok_or_else(|| CallError::Failed("the direct source of this release is gone".into()))?;
    let Some(password) = state
        .with_store(|s| s.eapi_password(source.id))
        .map_err(|e| CallError::Failed(e.message().to_owned()))?
        .map_err(|e| CallError::Failed(e.to_string()))?
    else {
        return Err(CallError::Failed("no password stored".into()));
    };
    if let Err(closed) = gate(&source, now) {
        return Err(CallError::Closed(closed));
    }
    let fail = |client: &Client<'_>, message: String| -> CallError {
        let message = crate::indexers::redact(&message, Some(&password), "***");
        if client.rate_limited {
            let now = auth::now();
            let until = client.source.paused_until.unwrap_or(now + RATE_LIMIT_PAUSE);
            let reason =
                if message.starts_with("rate_limited") || message.starts_with("login paused") {
                    message
                } else {
                    format!("rate_limited ({message})")
                };
            let _ = state.with_store(|s| s.pause_eapi_source(source.id, until, &reason));
            let _ = state.with_store(|s| s.eapi_outcome(source.id, Some(&reason), now));
            return CallError::Paused(Closed {
                reason,
                until: Some(until),
            });
        }
        let _ = state.with_store(|s| s.eapi_outcome(source.id, Some(&message), now));
        CallError::Failed(message)
    };
    let pause = |until: i64, reason: String| -> CallError {
        let reason = crate::indexers::redact(&reason, Some(&password), "***");
        let _ = state.with_store(|s| s.pause_eapi_source(source.id, until, &reason));
        CallError::Paused(Closed {
            reason,
            until: Some(until),
        })
    };
    let mut client = Client::new(
        state,
        source.clone(),
        source.username.clone(),
        password.clone(),
    );
    let (used, limit) = client.quota().map_err(|m| fail(&client, m))?;
    let _ = state.with_store(|s| s.save_quota(source.id, used, limit, now));
    if limit > 0 && used >= limit {
        return Err(pause(
            next_day(now),
            format!("quota_reached ({used}/{limit})"),
        ));
    }
    let (id, hash) = guid
        .as_deref()
        .and_then(|g| g.split_once('/'))
        .ok_or_else(|| fail(&client, "the release names no book".into()))?;
    let book = client.book(id, hash).map_err(|m| fail(&client, m))?;
    let link = client.file_link(&book).map_err(|m| fail(&client, m))?;
    let (file_name, data) = client
        .download(&link, &book.extension)
        .map_err(|m| fail(&client, m))?;
    let extension = std::path::Path::new(&file_name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !crate::books::EBOOK_EXTENSIONS.contains(&extension.as_str()) {
        return Err(fail(&client, format!("unsupported file type: {file_name}")));
    }
    let token = auth::new_token().map_err(|e| fail(&client, e.to_string()))?;
    let temp = std::env::temp_dir().join(format!(".symmedia-eapi-{token}.{extension}"));
    std::fs::write(&temp, &data)
        .map_err(|e| fail(&client, format!("writing the download: {e}")))?;
    let path = temp.to_string_lossy().into_owned();
    let download_id = state
        .with_store(|s| -> Result<i64, StoreError> {
            s.conn().execute(
                "INSERT INTO download (wanted_id, decision_id, client_id, client_ref, name,
                 protocol, state, size_bytes, local_path, created_at, updated_at)
                 VALUES (?1, ?2, NULL, ?3, ?4, 'eapi', 'completed', ?5, ?6, ?7, ?7)",
                params![
                    wanted,
                    decision_id,
                    format!("eapi:{decision_id}"),
                    name,
                    data.len() as i64,
                    path,
                    now
                ],
            )?;
            Ok(s.conn().last_insert_rowid())
        })
        .map_err(|e| fail(&client, e.message().to_owned()))?
        .map_err(|e| fail(&client, e.to_string()))?;
    let imported = crate::import::run(state, download_id);
    let _ = std::fs::remove_file(&temp);
    match imported {
        Ok(_) => {
            let _ = state.with_store(|s| {
                // The temporary file is gone; the import row keeps the library path.
                s.conn().execute(
                    "UPDATE download SET local_path = NULL WHERE id = ?1",
                    [download_id],
                )?;
                s.save_quota(source.id, used + 1, limit, now)?;
                s.eapi_outcome(source.id, None, now)
            });
            let _ = symaira_core_log::default_logger().info(format!(
                "download {download_id}: {name} from {}",
                source.label
            ));
            Ok(download_id)
        }
        Err(error) => {
            let _ = state.with_store(|s| {
                s.conn().execute(
                    "UPDATE download SET state = 'failed', error = ?2, updated_at = ?3 WHERE id = ?1",
                    params![download_id, error, now],
                )
            });
            Err(fail(&client, error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::testing::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeReq {
        method: String,
        path: String,
        body: String,
        cookie: String,
    }

    /// A stand-in source on 127.0.0.1: the client is exercised over real HTTP, never the network.
    fn serve(
        handler: impl Fn(&FakeReq) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let end = loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break None,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(i);
                    }
                };
                let Some(end) = end else { continue };
                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                let mut lines = head.split("\r\n");
                let mut first = lines.next().unwrap_or_default().split_whitespace();
                let method = first.next().unwrap_or_default().to_owned();
                let path = first.next().unwrap_or_default().to_owned();
                let mut cookie = String::new();
                let mut length = 0;
                for line in lines {
                    match line.split_once(':') {
                        Some((k, v)) if k.eq_ignore_ascii_case("cookie") => {
                            cookie = v.trim().to_owned()
                        }
                        Some((k, v)) if k.eq_ignore_ascii_case("content-length") => {
                            length = v.trim().parse().unwrap_or(0)
                        }
                        _ => {}
                    }
                }
                while buf.len() < end + 4 + length {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let body = String::from_utf8_lossy(&buf[end + 4..]).to_string();
                let (status, mut headers, payload) = handler(&FakeReq {
                    method,
                    path,
                    body,
                    cookie,
                });
                headers.push(("connection".into(), "close".into()));
                let mut out = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\n",
                    payload.len()
                );
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                let mut bytes = out.into_bytes();
                bytes.extend_from_slice(&payload);
                let _ = stream.write_all(&bytes);
            }
        });
        format!("http://{addr}")
    }

    fn json_reply(body: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
        (
            200,
            vec![("content-type".into(), "application/json".into())],
            body.as_bytes().to_vec(),
        )
    }

    fn source(domain: &str) -> Source {
        Source {
            id: 1,
            label: "Quelle".into(),
            domain: domain.into(),
            username: "leser@test.local".into(),
            enabled: true,
            paused_until: None,
            pause_reason: None,
            quota_used: None,
            quota_limit: None,
            quota_at: None,
            last_error: None,
            last_ok_at: None,
            has_password: true,
        }
    }

    fn client<'a>(state: &'a AppState, domain: &str) -> Client<'a> {
        Client::new(
            state,
            source(domain),
            "leser@test.local".into(),
            "geheim-123".into(),
        )
    }

    const BOOK: &str = r#"{"success":1,"books":[{"id":42,"hash":"h42","title":"Die Verwandlung","author":"Franz Kafka","year":1915,"extension":"epub","filesize":1048576,"dl":"/eapi/book/42/h42/file","language":"german"}]}"#;

    fn login_reply() -> (u16, Vec<(String, String)>, Vec<u8>) {
        let (status, mut headers, body) =
            json_reply(r#"{"success":1,"user":{"id":7,"remix_userkey":"key7"}}"#);
        headers.push(("set-cookie".into(), "remix_userid=7; Path=/".into()));
        headers.push(("set-cookie".into(), "remix_userkey=key7; Path=/".into()));
        (status, headers, body)
    }

    /// Phase 1: cookie sign-in, search, and a session that expired signs in again.
    #[test]
    fn login_search_and_relogin_after_an_expired_session() {
        let logins = Arc::new(AtomicUsize::new(0));
        let searches = Arc::new(AtomicUsize::new(0));
        let base = {
            let logins = logins.clone();
            let searches = searches.clone();
            serve(move |r| match (r.method.as_str(), r.path.as_str()) {
                ("POST", "/eapi/user/login") => {
                    assert!(r.body.contains("password=geheim-123"), "{}", r.body);
                    logins.fetch_add(1, Ordering::SeqCst);
                    login_reply()
                }
                ("POST", "/eapi/book/search") => {
                    let n = searches.fetch_add(1, Ordering::SeqCst);
                    assert!(r.body.contains("extensions%5B%5D=epub"), "{}", r.body);
                    if !r.cookie.contains("remix_userkey=key7") {
                        return json_reply(r#"{"success":0,"error":"Please sign in"}"#);
                    }
                    // The second search loses the session.
                    if n == 1 {
                        return json_reply(r#"{"success":0,"error":"Please login"}"#);
                    }
                    json_reply(BOOK)
                }
                _ => (404, Vec::new(), Vec::new()),
            })
        };
        let (_dir, state) = state();
        let mut client = client(&state, &base);
        let books = client.search("Kafka Die Verwandlung", "epub").unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(
            (books[0].id.as_str(), books[0].extension.as_str()),
            ("42", "epub")
        );
        let books = client.search("Kafka Die Verwandlung", "epub").unwrap();
        assert_eq!(books.len(), 1, "the repeated search found the book");
        assert_eq!(logins.load(Ordering::SeqCst), 2, "one new sign-in");
        assert_eq!(searches.load(Ordering::SeqCst), 3);
    }

    /// The file link route answers the download link; an HTML page instead of the file is refused.
    #[test]
    fn file_link_resolution_and_html_mask() {
        let base = serve(|r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("GET", "/eapi/book/42/h42/file") => {
                json_reply(r#"{"success":1,"file":{"downloadLink":"/get/Die%20Verwandlung.epub"}}"#)
            }
            ("GET", "/get/Die%20Verwandlung.epub") => (
                200,
                vec![
                    ("content-type".into(), "application/epub+zip".into()),
                    (
                        "content-disposition".into(),
                        "attachment; filename=\"Die Verwandlung.epub\"".into(),
                    ),
                ],
                b"EPUBDATA".to_vec(),
            ),
            ("GET", "/masked/book.epub") => (
                200,
                vec![("content-type".into(), "text/html; charset=utf-8".into())],
                b"<html>prove you are human</html>".to_vec(),
            ),
            _ => (404, Vec::new(), Vec::new()),
        });
        let (_dir, state) = state();
        let mut client = client(&state, &base);
        let book = Book {
            id: "42".into(),
            hash: "h42".into(),
            title: "Die Verwandlung".into(),
            author: "Franz Kafka".into(),
            year: None,
            extension: "epub".into(),
            size: None,
            dl: Some("/eapi/book/42/h42/file".into()),
            language: None,
        };
        let link = client.file_link(&book).unwrap();
        assert_eq!(link, format!("{base}/get/Die%20Verwandlung.epub"));
        let (name, data) = client.download(&link, "epub").unwrap();
        assert_eq!(
            (name.as_str(), data.as_slice()),
            ("Die Verwandlung.epub", b"EPUBDATA".as_slice())
        );

        let err = client
            .download(&format!("{base}/masked/book.epub"), "epub")
            .unwrap_err();
        assert!(err.contains("web page"), "{err}");
    }

    /// Quota numbers, including the older field names.
    #[test]
    fn quota_uses_both_field_names() {
        let base = serve(|r| match r.path.as_str() {
            "/eapi/user/login" => login_reply(),
            "/eapi/user/profile" => json_reply(
                r#"{"success":1,"user":{"dailyDownloadsCount":"3","dailyDownloadLimit":10}}"#,
            ),
            _ => (404, Vec::new(), Vec::new()),
        });
        let (_dir, state) = state();
        let mut client = client(&state, &base);
        assert_eq!(client.quota().unwrap(), (3, 10));
    }

    /// Phase 1: the password stays in the secret store; answers and errors never show it.
    #[test]
    fn the_password_never_leaves_the_store() {
        let (_dir, state) = state();
        let id = state
            .with_store(|s| {
                s.save_eapi_source(
                    None,
                    &SourceInput {
                        label: "Quelle".into(),
                        domain: "http://source.test".into(),
                        username: "leser@test.local".into(),
                        password: Some("geheim-123".into()),
                        enabled: true,
                    },
                )
            })
            .unwrap()
            .unwrap()
            .unwrap();
        let stored = state.with_store(|s| s.eapi_sources()).unwrap().unwrap();
        let json = serde_json::to_string(&stored).unwrap();
        assert!(stored[0].has_password && !json.contains("geheim"), "{json}");
        assert_eq!(
            state
                .with_store(|s| s.eapi_password(id))
                .unwrap()
                .unwrap()
                .as_deref(),
            Some("geheim-123")
        );

        let base = serve(|_| json_reply(r#"{"success":0,"error":"wrong password geheim-123"}"#));
        let mut client = client(&state, &base);
        let err = client.login().unwrap_err();
        assert!(!err.contains("geheim"), "{err}");
        assert!(err.contains("***"), "{err}");

        // A rejected sign-in is reported, never stored as a secret.
        assert!(
            state
                .with_store(|s| s.delete_eapi_source(id))
                .unwrap()
                .unwrap()
        );
        assert!(
            state
                .with_store(|s| s.eapi_password(id))
                .unwrap()
                .unwrap()
                .is_none()
        );
    }
    const EPUB: &[u8] = include_bytes!("../tests/fixtures/verwandlung.epub");

    /// A book library and one monitored E-Book wish of Franz Kafka's "Die Verwandlung".
    fn book_setup(domain: &str) -> (tempfile::TempDir, AppState, i64) {
        let (dir, state) = state();
        let books = dir.path().join("Bücher");
        std::fs::create_dir_all(&books).unwrap();
        let source_id = state
            .with_store(|s| {
                let _ = s
                    .create_library(
                        "Bücher",
                        crate::library::LibraryKind::Book,
                        books.to_str().unwrap(),
                        &["ger".into()],
                        &["ger".into()],
                    )
                    .unwrap()
                    .unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO wanted (kind, name, wikidata_id, state, format, authors,
                         created_at, updated_at)
                         VALUES ('book', 'Die Verwandlung', 'Q184546', 'monitored', 'ebook',
                                 '[\"Franz Kafka\"]', 0, 0)",
                        [],
                    )
                    .unwrap();
                s.save_eapi_source(
                    None,
                    &SourceInput {
                        label: "Quelle".into(),
                        domain: domain.into(),
                        username: "leser@test.local".into(),
                        password: Some("geheim-123".into()),
                        enabled: true,
                    },
                )
                .unwrap()
                .unwrap()
            })
            .unwrap();
        (dir, state, source_id)
    }

    /// The source's whole way: login, search, detail, file link, download, profile.
    fn source_server(used: i64, limit: i64) -> String {
        serve(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("POST", "/eapi/book/search") => {
                assert!(r.body.contains("message=Kafka"), "{}", r.body);
                assert!(r.body.contains("extensions%5B%5D=epub"), "{}", r.body);
                json_reply(BOOK)
            }
            ("GET", "/eapi/book/42/h42") => json_reply(
                r#"{"success":1,"book":{"id":42,"hash":"h42","title":"Die Verwandlung","author":"Franz Kafka","extension":"epub","filesize":208583,"dl":"/eapi/book/42/h42/file","language":"german"}}"#,
            ),
            ("GET", "/eapi/book/42/h42/file") => {
                json_reply(r#"{"success":1,"file":{"downloadLink":"/get/verwandlung.epub"}}"#)
            }
            ("GET", "/get/verwandlung.epub") => (
                200,
                vec![
                    ("content-type".into(), "application/epub+zip".into()),
                    (
                        "content-disposition".into(),
                        "attachment; filename=\"Verwandlung.epub\"".into(),
                    ),
                ],
                EPUB.to_vec(),
            ),
            ("GET", "/eapi/user/profile") => json_reply(&format!(
                r#"{{"success":1,"user":{{"downloads_today":{used},"downloads_limit":{limit}}}}}"#
            )),
            _ => (404, Vec::new(), Vec::new()),
        })
    }

    fn title_of(state: &AppState, wanted: i64) -> (String, Option<i64>) {
        state
            .with_store(|s| {
                s.conn()
                    .query_row(
                        "SELECT state, title_id FROM wanted WHERE id = ?1",
                        [wanted],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap()
            })
            .unwrap()
    }

    /// Phase 2: a book wish is searched at the direct source, decided by the book rules,
    /// downloaded and imported as `Author/Title/` into the work of the wish.
    #[test]
    fn a_book_wish_becomes_a_work_through_a_direct_source() {
        let base = source_server(0, 10);
        let (_dir, state, _source) = book_setup(&base);
        let report = crate::indexers::search_wanted(&state, 1).unwrap();
        assert_eq!(report.direct.len(), 1, "{report:?}");
        assert_eq!(report.direct[0].outcome, "ok");
        assert_eq!(report.direct[0].items, 1);
        assert_eq!(
            report.chosen,
            vec!["Franz Kafka - Die Verwandlung.epub German"]
        );

        let download = crate::downloads::send_chosen(&state, 1, &report.run_id)
            .unwrap()
            .expect("the source was used");
        let (wanted_state, title_id) = title_of(&state, 1);
        assert_eq!(wanted_state, "available");
        let title_id = title_id.expect("the wish has a work");
        let (title, qid, rel_path) = state
            .with_store(|s| {
                let title: String = s
                    .conn()
                    .query_row("SELECT name FROM title WHERE id = ?1", [title_id], |r| {
                        r.get(0)
                    })
                    .unwrap();
                let qid: Option<String> = s
                    .conn()
                    .query_row(
                        "SELECT wikidata_id FROM title WHERE id = ?1",
                        [title_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                let rel: String = s
                    .conn()
                    .query_row(
                        "SELECT rel_path FROM media_file WHERE title_id = ?1",
                        [title_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                (title, qid, rel)
            })
            .unwrap();
        assert_eq!(title, "Die Verwandlung");
        assert_eq!(qid.as_deref(), Some("Q184546"), "the work keeps the wish");
        assert_eq!(rel_path, "Franz Kafka/Die Verwandlung/Die Verwandlung.epub");
        let download = state
            .with_store(|s| s.download(download))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            (download.protocol.as_str(), download.state.as_str()),
            ("eapi", "imported")
        );
        // The quota cache counts the grab.
        let source = state
            .with_store(|s| s.eapi_source(1))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!((source.quota_used, source.quota_limit), (Some(1), Some(10)));
    }

    /// An exhausted quota stops the grab before a file is fetched and pauses the source.
    #[test]
    fn the_daily_quota_stops_the_grab_and_pauses_the_source() {
        let base = source_server(10, 10);
        let (_dir, state, _source) = book_setup(&base);
        let report = crate::indexers::search_wanted(&state, 1).unwrap();
        assert_eq!(report.chosen.len(), 1);
        let err = crate::downloads::send_chosen(&state, 1, &report.run_id).unwrap_err();
        assert!(err.contains("quota_reached"), "{err}");
        let source = state
            .with_store(|s| s.eapi_source(1))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            source.pause_reason.as_deref(),
            Some("quota_reached (10/10)")
        );
        assert!(source.paused_until.unwrap() > crate::auth::now());
        let report = crate::indexers::search_wanted(&state, 1).unwrap();
        assert_eq!(report.direct[0].outcome, "skipped");
        assert!(
            report.direct[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("quota_reached"),
            "{report:?}"
        );
        assert!(report.chosen.is_empty());
    }

    #[test]
    fn download_does_not_leak_session_cookies_cross_origin() {
        let source_url = serve(|r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("GET", "/same/book.epub") => {
                let has_cookie = r.cookie.contains("remix_userkey");
                if has_cookie {
                    (
                        200,
                        vec![("content-type".into(), "application/epub+zip".into())],
                        b"SAME_OK".to_vec(),
                    )
                } else {
                    (401, Vec::new(), Vec::new())
                }
            }
            _ => (404, Vec::new(), Vec::new()),
        });
        let seen_cookie = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let seen_cookie_srv = seen_cookie.clone();
        let cdn_url = serve(move |r| {
            *seen_cookie_srv.lock().unwrap() = (!r.cookie.is_empty()).then(|| r.cookie.clone());
            (
                200,
                vec![
                    ("content-type".into(), "application/epub+zip".into()),
                    ("set-cookie".into(), "remix_userkey=hijacked".into()),
                ],
                b"CDN_OK".to_vec(),
            )
        });
        let (_dir, state) = state();
        let mut client = client(&state, &source_url);
        client.login().unwrap();

        // Cross-origin download must not send source session cookies.
        let (_, data) = client
            .download(&format!("{cdn_url}/file.epub"), "epub")
            .unwrap();
        assert_eq!(data, b"CDN_OK");
        assert_eq!(*seen_cookie.lock().unwrap(), None);

        // Same-origin download still works with the original session cookies intact.
        let (_, same_data) = client
            .download(&format!("{source_url}/same/book.epub"), "epub")
            .unwrap();
        assert_eq!(same_data, b"SAME_OK");

        // Scheme downgrades and userinfo tricks do not count as the same origin.
        assert!(!same_origin(
            "https://source.example",
            "http://source.example/file"
        ));
        assert!(!same_origin(
            "https://source.example",
            "https://source.example@evil.example/file"
        ));
        assert!(same_origin(
            "https://Source.Example:443",
            "https://source.example/file"
        ));
    }

    /// Issue #56: two editions share the display name. Both decisions must keep their own
    /// `eapi` protocol, source and book id, and a failing first grab falls over to the second
    /// EAPI book instead of reporting `decision without indexer link`.
    #[tokio::test]
    async fn same_titled_eapi_editions_keep_their_source_and_hand_over_after_a_failure() {
        let base = serve(|r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("POST", "/eapi/book/search") => json_reply(
                r#"{"success":1,"books":[
                    {"id":42,"hash":"h42","title":"Die Verwandlung","author":"Franz Kafka","extension":"epub","filesize":1048576,"dl":"/dl/42","language":"german"},
                    {"id":43,"hash":"h43","title":"Die Verwandlung","author":"Franz Kafka","extension":"epub","filesize":2097152,"dl":"/dl/43","language":"german"}
                ]}"#,
            ),
            ("GET", "/eapi/book/42/h42") => json_reply(
                r#"{"success":1,"book":{"id":42,"hash":"h42","title":"Die Verwandlung","author":"Franz Kafka","extension":"epub","dl":"/dl/42","language":"german"}}"#,
            ),
            ("GET", "/eapi/book/43/h43") => json_reply(
                r#"{"success":1,"book":{"id":43,"hash":"h43","title":"Die Verwandlung","author":"Franz Kafka","extension":"epub","dl":"/dl/43","language":"german"}}"#,
            ),
            ("GET", "/dl/42") => (503, Vec::new(), b"upstream down".to_vec()),
            ("GET", "/dl/43") => (
                200,
                vec![
                    ("content-type".into(), "application/epub+zip".into()),
                    (
                        "content-disposition".into(),
                        "attachment; filename=\"Verwandlung.epub\"".into(),
                    ),
                ],
                EPUB.to_vec(),
            ),
            ("GET", "/eapi/user/profile") => {
                json_reply(r#"{"success":1,"user":{"downloads_today":0,"downloads_limit":10}}"#)
            }
            _ => (404, Vec::new(), Vec::new()),
        });
        let (_dir, state, source_id) = book_setup(&base);
        let result = crate::indexers::search_now(
            axum::extract::State(state.clone()),
            axum::extract::Path("1".to_owned()),
        )
        .await
        .expect("search_now answers");
        let json = result.0;
        assert_eq!(json["handover_error"], Value::Null, "{json}");
        assert!(
            json["download"].is_number(),
            "the second edition was grabbed: {json}"
        );
        type DecisionRow = (String, Option<String>, Option<i64>, Option<String>);
        let rows: Vec<DecisionRow> = state
            .with_store(|s| {
                let mut stmt = s
                    .conn()
                    .prepare(
                        "SELECT outcome, protocol, eapi_source_id, guid FROM release_decision
                         WHERE wanted_id = 1 AND outcome IN ('chosen', 'accepted') ORDER BY id",
                    )
                    .unwrap();
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .unwrap()
                    .collect::<Result<Vec<DecisionRow>, _>>()
                    .unwrap()
            })
            .unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows.iter().all(|(_, p, sid, guid)| {
                p.as_deref() == Some("eapi")
                    && *sid == Some(source_id)
                    && guid
                        .as_deref()
                        .is_some_and(|g| g.starts_with("42/") || g.starts_with("43/"))
            }),
            "{rows:?}"
        );
        let guids: std::collections::BTreeSet<_> =
            rows.iter().filter_map(|(_, _, _, g)| g.clone()).collect();
        assert_eq!(
            guids.len(),
            2,
            "each decision keeps its own book guid: {rows:?}"
        );
    }

    /// Issue #56: one session is shared across clients and both formats instead of a fresh
    /// login per search or grab.
    #[test]
    fn sessions_are_shared_across_clients_and_formats() {
        let logins = Arc::new(AtomicUsize::new(0));
        let logins_srv = logins.clone();
        let searches = Arc::new(AtomicUsize::new(0));
        let searches_srv = searches.clone();
        let base = serve(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => {
                logins_srv.fetch_add(1, Ordering::SeqCst);
                login_reply()
            }
            ("POST", "/eapi/book/search") => {
                searches_srv.fetch_add(1, Ordering::SeqCst);
                assert!(r.cookie.contains("remix_userkey=key7"), "{}", r.cookie);
                if r.body.contains("pdf") {
                    json_reply(BOOK)
                } else {
                    json_reply(r#"{"success":1,"books":[]}"#)
                }
            }
            ("GET", "/eapi/user/profile") => {
                assert!(r.cookie.contains("remix_userkey=key7"), "{}", r.cookie);
                json_reply(r#"{"success":1,"user":{"downloads_today":1,"downloads_limit":10}}"#)
            }
            _ => (404, Vec::new(), Vec::new()),
        });
        let (_dir, state, _sid) = book_setup(&base);

        let mut first = client(&state, &base);
        first.search("Kafka", "epub").unwrap();
        first.search("Kafka", "pdf").unwrap();
        drop(first);

        // A separate Client value (as built per search and per grab) reuses the session too.
        let mut second = client(&state, &base);
        second.search("Kafka", "epub").unwrap();
        assert_eq!(second.quota().unwrap(), (1, 10));

        assert_eq!(
            logins.load(Ordering::SeqCst),
            1,
            "session was logged in once"
        );
        assert_eq!(searches.load(Ordering::SeqCst), 3);
    }

    /// Issue #56: `HTTP 400 {"success":0,"error":"Too many logins..."}` and `HTTP 429` pause the
    /// source instead of looping over fresh logins.
    #[test]
    fn login_rate_limits_pause_the_source_without_retry_loops() {
        for (status, extra_header) in [
            (400u16, None),
            (429u16, Some(("retry-after".to_string(), "60".to_string()))),
        ] {
            let logins = Arc::new(AtomicUsize::new(0));
            let logins_srv = logins.clone();
            let searches = Arc::new(AtomicUsize::new(0));
            let searches_srv = searches.clone();
            let base = serve(move |r| match (r.method.as_str(), r.path.as_str()) {
                ("POST", "/eapi/user/login") => {
                    logins_srv.fetch_add(1, Ordering::SeqCst);
                    let mut reply = json_reply(
                        r#"{"success":0,"error":"Too many logins #2. Try again later."}"#,
                    );
                    reply.0 = status;
                    if let Some(ref h) = extra_header {
                        reply.1.push(h.clone());
                    }
                    reply
                }
                ("POST", "/eapi/book/search") => {
                    searches_srv.fetch_add(1, Ordering::SeqCst);
                    json_reply(BOOK)
                }
                _ => (404, Vec::new(), Vec::new()),
            });
            let (_dir, state, source_id) = book_setup(&base);
            let report = crate::indexers::search_wanted(&state, 1).unwrap();
            assert_eq!(report.direct[0].outcome, "skipped", "{report:?}");
            assert_eq!(logins.load(Ordering::SeqCst), 1, "only one sign-in tried");
            assert_eq!(searches.load(Ordering::SeqCst), 0);

            let row = state
                .with_store(|s| s.eapi_source(source_id))
                .unwrap()
                .unwrap()
                .unwrap();
            let now = crate::auth::now();
            let until = row.paused_until.expect("rate limit pauses the source");
            assert!(until > now, "{row:?}");
            if status == 429 {
                assert!(until - now <= 60, "Retry-After honoured: {row:?}");
            } else {
                assert!(until - now >= 14 * 60, "cooldown window: {row:?}");
            }
            assert!(
                row.pause_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("rate_limited")
            );

            // Further searches and direct logins stay closed while the cooldown runs.
            let report = crate::indexers::search_wanted(&state, 1).unwrap();
            assert_eq!(report.direct[0].outcome, "skipped");
            assert!(client(&state, &base).login().is_err());
            assert_eq!(
                logins.load(Ordering::SeqCst),
                1,
                "no login storm during cooldown"
            );
        }
    }

    /// Issue #56: transient 502/503 answers are retried on `contentAvailable` domains from
    /// `/eapi/info/domains`, for search as well as `/dl/...` downloads; unavailable domains are
    /// never contacted.
    #[test]
    fn transient_errors_rotate_over_available_domains_for_search_and_download() {
        let unavailable_hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = unavailable_hits.clone();
        let unavailable_url = serve(move |_| {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            (503, Vec::new(), Vec::new())
        });

        let alt_dl_calls = Arc::new(AtomicUsize::new(0));
        let alt_dl_srv = alt_dl_calls.clone();
        let alt_search_calls = Arc::new(AtomicUsize::new(0));
        let alt_search_srv = alt_search_calls.clone();
        let alt_url = serve(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("POST", "/eapi/book/search") => {
                alt_search_srv.fetch_add(1, Ordering::SeqCst);
                json_reply(BOOK)
            }
            ("GET", "/dl/dl42") => {
                alt_dl_srv.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    vec![
                        ("content-type".into(), "application/epub+zip".into()),
                        (
                            "content-disposition".into(),
                            "attachment; filename=\"Verwandlung.epub\"".into(),
                        ),
                    ],
                    EPUB.to_vec(),
                )
            }
            _ => (404, Vec::new(), Vec::new()),
        });

        let primary_search_calls = Arc::new(AtomicUsize::new(0));
        let primary_search_srv = primary_search_calls.clone();
        let domains_body = format!(
            r#"{{"success":1,"domains":[{{"domain":"{alt_url}","contentAvailable":true}},{{"domain":"{unavailable_url}","contentAvailable":false}},{{"domain":"{alt_url}","contentAvailable":true}}]}}"#
        );
        let primary_url = serve(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("POST", "/eapi/book/search") => {
                primary_search_srv.fetch_add(1, Ordering::SeqCst);
                (503, Vec::new(), Vec::new())
            }
            ("GET", "/eapi/info/domains") => json_reply(&domains_body),
            ("GET", "/dl/dl42") => (502, Vec::new(), Vec::new()),
            _ => (404, Vec::new(), Vec::new()),
        });

        // Domains from the same source are resolved once and cached; unavailable ones skipped.
        let parsed = parse_domains(&serde_json::json!({
            "domains": [
                {"domain": alt_url, "contentAvailable": true},
                {"domain": unavailable_url, "contentAvailable": false},
                "https://bare.example"
            ]
        }));
        assert_eq!(
            parsed,
            vec![alt_url.clone(), "https://bare.example".to_owned()]
        );

        let (_dir, state, _sid) = book_setup(&primary_url);
        let mut client = client(&state, &primary_url);
        let books = client.search("Kafka", "epub").unwrap();
        assert_eq!(books.len(), 1, "search rotated to the available domain");
        assert_eq!(alt_search_calls.load(Ordering::SeqCst), 1);
        assert!(primary_search_calls.load(Ordering::SeqCst) >= 1);

        let link = format!("{primary_url}/dl/dl42");
        let (name, data) = client.download(&link, "epub").unwrap();
        assert_eq!(name, "Verwandlung.epub");
        assert_eq!(data, EPUB);
        assert_eq!(
            alt_dl_calls.load(Ordering::SeqCst),
            1,
            "download rotated to alt"
        );

        assert_eq!(
            unavailable_hits.load(Ordering::SeqCst),
            0,
            "contentAvailable:false domains must never be contacted"
        );
    }

    /// A rate limit during a search (not only at sign-in) pauses the source once, records the
    /// outcome and honours Retry-After through the same helper as the login path.
    #[test]
    fn a_rate_limit_during_search_pauses_the_source_once() {
        let searches = Arc::new(AtomicUsize::new(0));
        let searches_srv = searches.clone();
        let base = serve(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/eapi/user/login") => login_reply(),
            ("POST", "/eapi/book/search") => {
                searches_srv.fetch_add(1, Ordering::SeqCst);
                let mut reply = json_reply(r#"{"success":0,"error":"Too many requests"}"#);
                reply.1.push(("retry-after".into(), "120".into()));
                reply
            }
            _ => (404, Vec::new(), Vec::new()),
        });
        let (_dir, state, source_id) = book_setup(&base);
        let mut client = client(&state, &base);
        let err = client.search("Kafka", "epub").unwrap_err();
        assert!(err.starts_with("rate_limited"), "{err}");
        assert_eq!(searches.load(Ordering::SeqCst), 1, "no retry loop");
        let row = state
            .with_store(|s| s.eapi_source(source_id))
            .unwrap()
            .unwrap()
            .unwrap();
        let now = crate::auth::now();
        let until = row.paused_until.expect("the source is paused");
        assert!((until - now).abs() <= 120, "Retry-After honoured: {row:?}");
        assert!(
            row.pause_reason
                .as_deref()
                .unwrap_or("")
                .contains("rate_limited")
        );
        assert!(
            row.last_error
                .as_deref()
                .unwrap_or("")
                .contains("rate_limited"),
            "the refusal is recorded for the services page"
        );
        // While the cooldown runs, a fresh sign-in stays closed without another request.
        assert!(client.login().is_err());
        assert_eq!(searches.load(Ordering::SeqCst), 1);
    }
}
