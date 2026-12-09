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

/// A signed-in session. Cookies are carried explicitly because `Net` keeps none.
pub struct Client<'a> {
    state: &'a AppState,
    pub source: Source,
    email: String,
    password: String,
    cookies: Vec<(String, String)>,
}

impl<'a> Client<'a> {
    pub fn new(state: &'a AppState, source: Source, email: String, password: String) -> Self {
        Self {
            state,
            source,
            email,
            password,
            cookies: Vec::new(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.source.domain.trim_end_matches('/'))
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

    /// Sends one request with the session's cookies and keeps new ones.
    fn send(&mut self, request: Request) -> Result<Reply, String> {
        let request = match self.cookie_header() {
            Some(cookie) => request.header("cookie", cookie),
            None => request,
        };
        let reply = self.state.net().send(request).map_err(|e| e.to_string())?;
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
        }
        Ok(reply)
    }

    pub fn login(&mut self) -> Result<(), String> {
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
            .map_err(|e| self.redact(&e.to_string()))?;
        if reply.status == 401 || reply.status == 403 {
            return Err("credentials rejected".into());
        }
        if !(200..300).contains(&reply.status) {
            return Err(format!("HTTP {}", reply.status));
        }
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
            .map_err(|_| "the sign-in answered no JSON".to_owned())?;
        if value.get("success").and_then(Value::as_i64) != Some(1) {
            return Err(self.redact(&error_text(&value, "the sign-in was rejected")));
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
            return Err("the sign-in set no session".into());
        }
        Ok(())
    }

    fn redact(&self, text: &str) -> String {
        crate::indexers::redact(text, Some(&self.password), "***")
    }

    /// One JSON call; a lost session signs in again once.
    fn call(&mut self, build: impl Fn(&Self) -> Request) -> Result<Value, String> {
        for attempt in 0..2 {
            if self.cookie_header().is_none() {
                self.login()?;
            }
            let reply = self.send(build(self))?;
            if reply.status == 401 || reply.status == 403 {
                if attempt == 0 {
                    self.cookies.clear();
                    continue;
                }
                return Err(format!("HTTP {}", reply.status));
            }
            if !(200..300).contains(&reply.status) {
                return Err(format!("HTTP {}", reply.status));
            }
            let value: Value = serde_json::from_slice(&reply.body)
                .map_err(|_| "the answer is not JSON".to_owned())?;
            if value.get("success").and_then(Value::as_i64) == Some(1) {
                return Ok(value);
            }
            let message = self.redact(&error_text(&value, "the source refused the request"));
            if attempt == 0 && is_auth_error(&message) {
                self.cookies.clear();
                continue;
            }
            return Err(message);
        }
        Err("the session expired".into())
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
        let value = self.call(|c| Request::get(c.url(&format!("/eapi/book/{id}/{hash}"))))?;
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
        let url = absolute(&self.source.domain, &dl);
        if !same_origin(&self.source.domain, &url)
            || !url.contains("/eapi/book/")
            || !url.ends_with("/file")
        {
            return Ok(url);
        }
        let value = self.call(|_| Request::get(url.clone()))?;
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
        Ok(absolute(&self.source.domain, link))
    }

    /// The file with its name from `Content-Disposition`. An HTML page instead of a file is the
    /// source's anti-bot answer and is refused, not parsed (R35). Session cookies only go to the
    /// source's own origin, never to third-party download hosts.
    pub fn download(&mut self, link: &str, expected: &str) -> Result<(String, Vec<u8>), String> {
        let reply = if same_origin(&self.source.domain, link) {
            self.send(Request::get(link))?
        } else {
            self.state
                .net()
                .send(Request::get(link))
                .map_err(|e| self.redact(&e.to_string()))?
        };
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
        if content_type.starts_with("text/html") && !name.to_ascii_lowercase().ends_with(".html") {
            return Err("the source answered with a web page instead of the file".into());
        }
        Ok((name, reply.body))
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
                    break;
                }
            }
        }
        match error {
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
    let fail = |message: String| -> CallError {
        let message = crate::indexers::redact(&message, Some(&password), "***");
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
    let (used, limit) = client.quota().map_err(&fail)?;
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
        .ok_or_else(|| fail("the release names no book".into()))?;
    let book = client.book(id, hash).map_err(&fail)?;
    let link = client.file_link(&book).map_err(&fail)?;
    let (file_name, data) = client.download(&link, &book.extension).map_err(&fail)?;
    let extension = std::path::Path::new(&file_name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !crate::books::EBOOK_EXTENSIONS.contains(&extension.as_str()) {
        return Err(fail(format!("unsupported file type: {file_name}")));
    }
    let token = auth::new_token().map_err(|e| fail(e.to_string()))?;
    let temp = std::env::temp_dir().join(format!(".symmedia-eapi-{token}.{extension}"));
    std::fs::write(&temp, &data).map_err(|e| fail(format!("writing the download: {e}")))?;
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
        .map_err(|e| fail(e.message().to_owned()))?
        .map_err(|e| fail(e.to_string()))?;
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
            Err(fail(error))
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
}
