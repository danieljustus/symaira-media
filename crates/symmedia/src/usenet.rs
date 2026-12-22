//! Built-in Usenet engine (M2b; R03, ADR 0010, D73). Phase 1: the news servers it uses
//! (address, TLS, account, connections, priority) with the password in the secret store, and the
//! connection check. API answers say `has_password`, never the password (R22).

use std::path::Path;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::downloads::Client;
use crate::nntp::{Conn, NntpError};
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Serialize)]
pub struct UsenetServer {
    pub id: i64,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: Option<String>,
    pub connections: u32,
    pub priority: u32,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub last_ok_at: Option<i64>,
    pub has_password: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServerInput {
    pub name: String,
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default = "yes")]
    pub tls: bool,
    #[serde(default)]
    pub username: Option<String>,
    /// Empty string removes it; absent keeps it.
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_connections")]
    pub connections: u32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

fn default_connections() -> u32 {
    8
}

fn secret_name(id: i64) -> String {
    format!("usenet_server:{id}:secret")
}

const COLUMNS: &str = "u.id, u.name, u.host, u.port, u.tls, u.username, u.connections, u.priority,
    u.enabled, u.last_error, u.last_ok_at,
    EXISTS (SELECT 1 FROM secret s WHERE s.name = 'usenet_server:' || u.id || ':secret')";

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<UsenetServer> {
    Ok(UsenetServer {
        id: r.get(0)?,
        name: r.get(1)?,
        host: r.get(2)?,
        port: r.get(3)?,
        tls: r.get(4)?,
        username: r.get(5)?,
        connections: r.get(6)?,
        priority: r.get(7)?,
        enabled: r.get(8)?,
        last_error: r.get(9)?,
        last_ok_at: r.get(10)?,
        has_password: r.get(11)?,
    })
}

impl Store {
    /// Servers in the order the engine asks them: priority, then id.
    pub fn usenet_servers(&self) -> Result<Vec<UsenetServer>, StoreError> {
        let mut st = self.conn().prepare(&format!(
            "SELECT {COLUMNS} FROM usenet_server u ORDER BY u.priority, u.id"
        ))?;
        let rows = st.query_map([], from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn usenet_server(&self, id: i64) -> Result<Option<UsenetServer>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM usenet_server u WHERE u.id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// `Err(())` when the name is taken.
    pub fn save_usenet_server(
        &self,
        id: Option<i64>,
        i: &ServerInput,
    ) -> Result<Result<i64, ()>, StoreError> {
        let port = i.port.unwrap_or(if i.tls { 563 } else { 119 });
        let result = match id {
            None => self
                .conn()
                .execute(
                    "INSERT INTO usenet_server (name, host, port, tls, username, connections,
                     priority, enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        i.name,
                        i.host,
                        port,
                        i.tls,
                        i.username,
                        i.connections,
                        i.priority,
                        i.enabled,
                        auth::now()
                    ],
                )
                .map(|_| self.conn().last_insert_rowid()),
            Some(id) => self
                .conn()
                .execute(
                    "UPDATE usenet_server SET name = ?2, host = ?3, port = ?4, tls = ?5,
                     username = ?6, connections = ?7, priority = ?8, enabled = ?9 WHERE id = ?1",
                    params![
                        id,
                        i.name,
                        i.host,
                        port,
                        i.tls,
                        i.username,
                        i.connections,
                        i.priority,
                        i.enabled
                    ],
                )
                .map(|_| id),
        };
        let id = match result {
            Ok(id) => id,
            Err(e) if crate::invitations::is_unique_violation(&e) => return Ok(Err(())),
            Err(e) => return Err(e.into()),
        };
        match i.password.as_deref() {
            Some("") => self.delete_secret(&secret_name(id))?,
            Some(s) => self.put_secret(&secret_name(id), s.as_bytes())?,
            None => {}
        }
        Ok(Ok(id))
    }

    pub fn delete_usenet_server(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_secret(&secret_name(id))?;
        Ok(self
            .conn()
            .execute("DELETE FROM usenet_server WHERE id = ?1", [id])?
            == 1)
    }

    pub fn usenet_password(&self, id: i64) -> Result<String, StoreError> {
        Ok(self
            .get_secret(&secret_name(id))?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default())
    }

    pub(crate) fn usenet_server_error(&self, id: i64, error: &str) -> Result<(), StoreError> {
        self.usenet_outcome(id, Some(error))
    }

    pub(crate) fn usenet_server_ok(&self, id: i64) -> Result<(), StoreError> {
        self.usenet_outcome(id, None)
    }

    fn usenet_outcome(&self, id: i64, error: Option<&str>) -> Result<(), StoreError> {
        match error {
            Some(e) => self.conn().execute(
                "UPDATE usenet_server SET last_error = ?2 WHERE id = ?1",
                params![id, e],
            )?,
            None => self.conn().execute(
                "UPDATE usenet_server SET last_error = NULL, last_ok_at = ?2 WHERE id = ?1",
                params![id, auth::now()],
            )?,
        };
        Ok(())
    }
}

/// Opens a session the way the engine will: connect, TLS, login, DATE. Blocking.
pub fn open_session(s: &UsenetServer, password: &str) -> Result<Conn, NntpError> {
    let mut conn = Conn::open(&s.host, s.port, s.tls, TIMEOUT)?;
    if let Some(user) = s.username.as_deref().filter(|u| !u.is_empty()) {
        conn.login(user, password)?;
    }
    Ok(conn)
}

/// Stores what a manual test found. A failed one lets the engine's next good article clear it.
fn record_test(state: &AppState, id: i64, result: &Result<String, String>) {
    let error = result.as_ref().err().map(String::as_str);
    let _ = state.with_store(|s| s.usenet_outcome(id, error));
    if error.is_some() {
        crate::usenet_engine::recheck_server(state, id);
    }
}

pub fn test_server(s: &UsenetServer, password: &str) -> Result<String, String> {
    let mut conn = open_session(s, password).map_err(|e| e.to_string())?;
    conn.date().map_err(|e| e.to_string())?;
    let greeting = conn.greeting.clone();
    conn.quit();
    Ok(greeting)
}

/// The download folder must exist (or be creatable) and take a file.
pub fn check_folder(dir: &str) -> Result<(), String> {
    let path = Path::new(dir);
    std::fs::create_dir_all(path).map_err(|e| format!("{dir}: {e}"))?;
    let probe = path.join(".symmedia-write-test");
    std::fs::write(&probe, b"ok").map_err(|e| format!("{dir}: {e}"))?;
    let _ = std::fs::remove_file(probe);
    Ok(())
}

/// `client_test` of the built-in Usenet way: folder writable, every enabled server answers.
pub fn client_test(state: &AppState, c: &Client) -> Result<String, String> {
    let dir = c
        .options
        .download_dir
        .as_deref()
        .ok_or("no download folder")?;
    check_folder(dir)?;
    let servers = state
        .with_store(|s| s.usenet_servers())
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let enabled: Vec<_> = servers.into_iter().filter(|s| s.enabled).collect();
    if enabled.is_empty() {
        return Err("no news server set up".into());
    }
    let mut ok = Vec::new();
    for s in &enabled {
        let password = state
            .with_store(|st| st.usenet_password(s.id))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let r = test_server(s, &password);
        record_test(state, s.id, &r);
        match r {
            Ok(_) => ok.push(s.name.clone()),
            Err(e) => return Err(format!("{}: {e}", s.name)),
        }
    }
    Ok(format!(
        "built-in Usenet engine, servers: {}",
        ok.join(", ")
    ))
}

// HTTP --------------------------------------------------------------------------------------

fn validate(i: &mut ServerInput) -> Result<(), ApiError> {
    i.name = api::clean_name(&i.name, 80)?;
    i.host = i.host.trim().to_owned();
    i.username = i
        .username
        .take()
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());
    if i.host.is_empty()
        || i.host.len() > 253
        || !i
            .host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
    {
        return Err(ApiError::invalid("host must be a host name or IP address"));
    }
    if i.port == Some(0) {
        return Err(ApiError::invalid("port must be between 1 and 65535"));
    }
    if !(1..=100).contains(&i.connections) {
        return Err(ApiError::invalid("connections must be between 1 and 100"));
    }
    if i.priority > 99 {
        return Err(ApiError::invalid("priority must be between 0 and 99"));
    }
    if i.username
        .as_deref()
        .is_some_and(|u| u.len() > 200 || u.contains(['\r', '\n']))
    {
        return Err(ApiError::invalid("username is too long or has line breaks"));
    }
    if i.password
        .as_deref()
        .is_some_and(|p| p.len() > 500 || p.contains(['\r', '\n']))
    {
        return Err(ApiError::invalid("password is too long or has line breaks"));
    }
    Ok(())
}

fn existing(state: &AppState, key: &str) -> Result<UsenetServer, ApiError> {
    let id = api::parse_id(key)?;
    state
        .with_store(|s| s.usenet_server(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

async fn save(
    state: AppState,
    id: Option<i64>,
    mut body: ServerInput,
) -> Result<UsenetServer, ApiError> {
    validate(&mut body)?;
    let saved = state
        .with_store(|s| s.save_usenet_server(id, &body))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("name_taken", "this name is already in use"))?;
    state
        .with_store(|s| s.usenet_server(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let servers = state
        .with_store(|s| s.usenet_servers())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "usenet_servers": servers })))
}

pub(crate) async fn create(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<ServerInput>,
) -> Result<Response, ApiError> {
    let s = save(state, None, body).await?;
    Ok((StatusCode::CREATED, api::ok(json!({ "usenet_server": s }))).into_response())
}

pub(crate) async fn update(
    State(state): State<AppState>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<ServerInput>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?.id;
    let s = save(state, Some(id), body).await?;
    Ok(api::ok(json!({ "usenet_server": s })))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let id = existing(&state, &key)?.id;
    state
        .with_store(|s| s.delete_usenet_server(id))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn test(
    State(state): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let server = existing(&state, &key)?;
    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let password = worker
            .with_store(|s| s.usenet_password(server.id))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let r = test_server(&server, &password);
        record_test(&worker, server.id, &r);
        r
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(api::ok(match result {
        Ok(greeting) => json!({ "ok": true, "greeting": greeting }),
        Err(e) => json!({ "ok": false, "error": e }),
    }))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::server::router;
    use crate::server::testing::*;

    const PASSWORD: &str = "nntp-passwort-4711";

    /// Phase 1 acceptance: news servers with the password only in the secret store, checked
    /// against a real NNTP conversation; the built-in way checks folder and servers.
    #[tokio::test(flavor = "multi_thread")]
    async fn news_servers_and_the_builtin_way() {
        let port = crate::nntp::testing::serve("daniel", PASSWORD, vec![]);
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let call = |method: &'static str, uri: String, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, &uri, Some(&owner), body)).await }
        };

        let (status, body) = call(
            "POST",
            "/api/v1/usenet-servers".into(),
            json!({
            "name": "Test", "host": "127.0.0.1", "port": port, "tls": false,
            "username": "daniel", "password": "falsch", "connections": 4}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["usenet_server"]["id"].as_i64().unwrap();
        assert_eq!(body["usenet_server"]["has_password"], true);
        let (_, t) = call(
            "POST",
            format!("/api/v1/usenet-servers/{id}/test"),
            Value::Null,
        )
        .await;
        assert_eq!(t["ok"], false, "{t}");
        assert!(t["error"].as_str().unwrap().contains("481"), "{t}");

        // A new password; leaving it out later keeps it.
        let (status, _) = call(
            "PUT",
            format!("/api/v1/usenet-servers/{id}"),
            json!({
            "name": "Test", "host": "127.0.0.1", "port": port, "tls": false,
            "username": "daniel", "password": PASSWORD}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, body) = call(
            "PUT",
            format!("/api/v1/usenet-servers/{id}"),
            json!({
            "name": "Test", "host": "127.0.0.1", "port": port, "tls": false, "username": "daniel",
            "connections": 6}),
        )
        .await;
        assert_eq!(body["usenet_server"]["connections"], 6);
        let (_, t) = call(
            "POST",
            format!("/api/v1/usenet-servers/{id}/test"),
            Value::Null,
        )
        .await;
        assert_eq!(t["ok"], true, "{t}");
        assert_eq!(t["greeting"], "test server ready");
        let (_, list) = call("GET", "/api/v1/usenet-servers".into(), Value::Null).await;
        assert!(
            list["usenet_servers"][0]["last_ok_at"].is_number(),
            "{list}"
        );
        for bad in [
            json!({"name": "x", "host": "a b"}),
            json!({"name": "x", "host": "h", "connections": 0}),
            json!({"name": "", "host": "h"}),
            json!({"name": "x", "host": "h", "password": "a\r\nQUIT"}),
        ] {
            let (status, _) = call("POST", "/api/v1/usenet-servers".into(), bad.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }

        // The built-in way: a folder, then the check covers every enabled server.
        let downloads = tempfile::tempdir().unwrap();
        let (status, body) = call(
            "POST",
            "/api/v1/download-clients".into(),
            json!({
            "name": "Eingebaut", "kind": "usenet",
            "options": {"download_dir": downloads.path().join("usenet")}}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["download_client"]["kind"], "usenet");
        let cid = body["download_client"]["id"].as_i64().unwrap();
        let (_, t) = call(
            "POST",
            format!("/api/v1/download-clients/{cid}/test"),
            Value::Null,
        )
        .await;
        assert_eq!(t["ok"], true, "{t}");
        assert!(downloads.path().join("usenet").is_dir());
        let (status, _) = call(
            "POST",
            "/api/v1/download-clients".into(),
            json!({
            "name": "Zweiter", "kind": "usenet", "options": {"download_dir": "/tmp/x"}}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "one built-in Usenet way");
        let (status, _) = call(
            "POST",
            "/api/v1/download-clients".into(),
            json!({
            "name": "Ohne", "kind": "torrent", "options": {"download_dir": "relativ"}}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // The password is nowhere in answers or the database file.
        let (_, list) = call("GET", "/api/v1/usenet-servers".into(), Value::Null).await;
        let (_, status_all) = call("GET", "/api/v1/status".into(), Value::Null).await;
        assert!(!format!("{list}{status_all}").contains(PASSWORD));
        let db = std::fs::read(dir.path().join("symmedia.db")).unwrap();
        assert!(!db.windows(PASSWORD.len()).any(|w| w == PASSWORD.as_bytes()));
        let (status, _) = call(
            "DELETE",
            format!("/api/v1/usenet-servers/{id}"),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
}
