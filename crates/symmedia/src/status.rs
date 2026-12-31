//! Operation status for people and agents (M2a phase 9; R19 to R21, 04a section 2):
//! `GET /status` (adapters, limits, host limits, jobs), `GET /errors` (everything that needs a
//! look), `GET /rules` (what decides), `GET /events` (server-sent events). Nothing here returns
//! a secret: adapters serialize without keys (`has_api_key`, `has_secret` only).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::extract::State;
use axum::extract::connect_info::ConnectInfo;
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::{Extension, Json};
use rusqlite::params;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::access::SessionToken;
use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::auth;
use crate::server::AppState;
use crate::store::{Store, StoreError};
use symmedia_domain::permissions::{Libraries, Permission};

/// Events kept for slow listeners; older ones are dropped for that listener only.
pub const EVENT_BUFFER: usize = 256;

pub fn channel() -> broadcast::Sender<Value> {
    broadcast::channel(EVENT_BUFFER).0
}

/// Publishes an event (`download`, `import`, `cleanup`, `history`, `proposal`, `job`). Without
/// listeners it goes nowhere; that is fine, the state is in the database.
pub fn emit(state: &AppState, kind: &str, data: Value) {
    let _ = state
        .events()
        .send(json!({ "type": kind, "at": auth::now(), "data": data }));
}

impl Store {
    pub fn status(&self) -> Result<Value, StoreError> {
        let count = |sql: &str| -> Result<i64, StoreError> {
            Ok(self.conn().query_row(sql, [], |r| r.get(0))?)
        };
        let jobs = json!({
            "pending": count("SELECT COUNT(*) FROM job WHERE state = 'pending'")?,
            "running": count("SELECT COUNT(*) FROM job WHERE state = 'leased'")?,
            "dead_last_7_days": self.conn().query_row(
                "SELECT COUNT(*) FROM job WHERE state = 'dead' AND updated_at > ?1",
                [auth::now() - 7 * 86_400],
                |r| r.get::<_, i64>(0),
            )?,
        });
        let queue = json!({
            "active": count("SELECT COUNT(*) FROM download WHERE state IN ('queued', 'downloading')")?,
            "waiting_for_import": count("SELECT COUNT(*) FROM download WHERE state = 'completed'")?,
        });
        let trash = self.conn().query_row(
            "SELECT COUNT(*), COALESCE(SUM(i.size), 0) FROM trash_item i
             JOIN journal j ON j.id = i.journal_id WHERE i.state = 'trashed' AND j.state = 'done'",
            [],
            |r| Ok(json!({ "items": r.get::<_, i64>(0)?, "bytes": r.get::<_, i64>(1)? })),
        )?;
        Ok(json!({
            "server": {
                "version": env!("CARGO_PKG_VERSION"),
                "shadow_mode": self.shadow_mode()?,
                "torrent_enabled": self.torrent_enabled()?,
            },
            "jobs": jobs,
            "queue": queue,
            "indexers": self.indexers()?,
            "download_clients": self.download_clients()?,
            "foreign_servers": self.foreign_servers()?,
            "trash": trash,
            "journal_open": count("SELECT COUNT(*) FROM journal WHERE state = 'open'")?,
            "wanted": {
                "monitored": count("SELECT COUNT(*) FROM wanted WHERE state = 'monitored'")?,
                "downloading": count("SELECT COUNT(*) FROM wanted WHERE state = 'downloading'")?,
                "proposals_open": count("SELECT COUNT(*) FROM command WHERE state = 'proposed'")?,
            },
        }))
    }

    /// The built-in engines (M2b phase 6): configured, folders, news servers, open work.
    pub fn engines_status(&self) -> Result<Value, StoreError> {
        use crate::downloads::ClientKind;
        let clients = self.download_clients()?;
        let way = |kind: ClientKind| clients.iter().find(|c| c.kind == kind);
        let count = |sql: &str| -> Result<i64, StoreError> {
            Ok(self.conn().query_row(sql, [], |r| r.get(0))?)
        };
        let servers: Vec<Value> = self
            .usenet_servers()?
            .iter()
            .map(|s| {
                json!({ "id": s.id, "name": s.name, "enabled": s.enabled, "tls": s.tls,
                        "connections": s.connections, "priority": s.priority,
                        "last_error": s.last_error, "last_ok_at": s.last_ok_at })
            })
            .collect();
        let usenet = way(ClientKind::Usenet);
        let torrent = way(ClientKind::Torrent);
        Ok(json!({
            "usenet": {
                "configured": usenet.is_some(),
                "enabled": usenet.is_some_and(|c| c.enabled),
                "download_dir": usenet.and_then(|c| c.options.download_dir.clone()),
                "last_error": usenet.and_then(|c| c.last_error.clone()),
                "servers": servers,
                "jobs_open": count("SELECT COUNT(*) FROM usenet_job WHERE state = 'queued'")?,
            },
            "torrent": {
                "configured": torrent.is_some(),
                "enabled": torrent.is_some_and(|c| c.enabled),
                "download_dir": torrent.and_then(|c| c.options.download_dir.clone()),
                "last_error": torrent.and_then(|c| c.last_error.clone()),
                "bind_interface": torrent.and_then(|c| c.options.bind_interface.clone()),
                "ratio_limit": torrent.map(|c| c.options.ratio_limit.unwrap_or(crate::torrent_engine::DEFAULT_RATIO)),
                "seed_minutes": torrent.map(|c| c.options.seed_minutes.unwrap_or(crate::torrent_engine::DEFAULT_SEED_MINUTES)),
                "active": count("SELECT COUNT(*) FROM torrent_job WHERE state = 'active'")?,
                "seeded_waiting_for_import": count("SELECT COUNT(*) FROM torrent_job WHERE state = 'seeded'")?,
            },
        }))
    }

    /// Everything that failed or waits for a person, newest first, at most 200; tasks only of
    /// these libraries.
    pub fn errors(&self, libraries: &Libraries) -> Result<Vec<Value>, StoreError> {
        let mut out = Vec::new();
        let mut push =
            |source: &str, name: String, error: String, at: Option<i64>, id: Option<i64>| {
                out.push(
                    json!({ "source": source, "id": id, "name": name, "error": error, "at": at }),
                );
            };
        let week = auth::now() - 7 * 86_400;
        let mut st = self.conn().prepare(
            "SELECT id, kind, key, COALESCE(last_error, ''), updated_at FROM job
             WHERE state = 'dead' AND updated_at > ?1 ORDER BY updated_at DESC",
        )?;
        let mut shown = 0;
        for row in st.query_map([week], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })? {
            let (id, kind, key, error, at) = row?;
            if !crate::commands::job_in_scope(self, libraries, Some(id))? {
                continue;
            }
            shown += 1;
            if shown > 50 {
                break;
            }
            push("job", format!("{kind} ({key})"), error, Some(at), Some(id));
        }
        for ix in self.indexers()? {
            if let Some(reason) = ix
                .pause_reason
                .clone()
                .filter(|_| ix.paused_until.is_some_and(|u| u > auth::now()))
            {
                push(
                    "indexer",
                    ix.name.clone(),
                    format!("paused: {reason}"),
                    ix.paused_until,
                    Some(ix.id),
                );
            } else if let Some(e) = ix.last_error.clone() {
                push("indexer", ix.name.clone(), e, None, Some(ix.id));
            }
        }
        for c in self.download_clients()? {
            if let Some(e) = c.last_error.clone() {
                push("download_client", c.name.clone(), e, None, Some(c.id));
            }
        }
        for s in self.usenet_servers()? {
            if let Some(e) = s.last_error.clone().filter(|_| s.enabled) {
                push("usenet_server", s.name.clone(), e, None, Some(s.id));
            }
        }
        for f in self.foreign_servers()? {
            if let Some(e) = f.last_error.clone() {
                push(
                    "foreign_server",
                    f.name.clone(),
                    e,
                    f.last_attempt_at,
                    Some(f.id),
                );
            } else if f.enabled && f.last_complete_at.is_none() {
                push(
                    "foreign_server",
                    f.name.clone(),
                    "never fetched completely".into(),
                    None,
                    Some(f.id),
                );
            }
        }
        let mut st = self.conn().prepare(
            "SELECT id, name, state, COALESCE(error, ''), updated_at, wanted_id FROM download
             WHERE state IN ('failed', 'rejected') AND updated_at > ?1 ORDER BY updated_at DESC",
        )?;
        let mut failed = 0;
        for row in st.query_map(params![week], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })? {
            let (id, name, state, error, at, wish) = row?;
            if !crate::commands::wish_in_scope(self, libraries, wish)? {
                continue;
            }
            failed += 1;
            if failed > 50 {
                break;
            }
            push(
                "download",
                name,
                format!("{state}: {error}"),
                Some(at),
                Some(id),
            );
        }
        for j in self.journal_in(libraries, Some("open"))? {
            push(
                "journal",
                format!("{} {}", j.operation, j.source),
                j.error.unwrap_or_default(),
                Some(j.updated_at),
                Some(j.id),
            );
        }
        out.sort_by_key(|v| std::cmp::Reverse(v["at"].as_i64().unwrap_or(i64::MAX)));
        out.truncate(200);
        Ok(out)
    }

    /// What decides: languages per library, quality and device profiles with the codecs they
    /// allow, cleanup rules, switches.
    pub fn rules_overview(&self) -> Result<Value, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT id, name, kind, required_languages, preferred_languages, quality_profile_id
             FROM library ORDER BY id",
        )?;
        let libraries: Vec<Value> = st
            .query_map([], |r| {
                let langs = |s: String| serde_json::from_str::<Value>(&s).unwrap_or(Value::Null);
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "name": r.get::<_, String>(1)?,
                    "kind": r.get::<_, String>(2)?,
                    "required_languages": langs(r.get(3)?),
                    "preferred_languages": langs(r.get(4)?),
                    "quality_profile_id": r.get::<_, Option<i64>>(5)?,
                }))
            })?
            .collect::<Result<_, _>>()?;
        let codecs = self
            .rules_for("movie", None)?
            .or(self.rules_for("series", None)?)
            .map(|(_, r)| r.codecs.iter().map(|c| c.as_str()).collect::<Vec<_>>());
        Ok(json!({
            "libraries": libraries,
            "quality_profiles": self.quality_profiles()?,
            "device_profiles": self.device_profiles()?,
            "allowed_video_codecs": codecs,
            "excluded_video_codecs": symmedia_domain::decision::EXCLUDED_CODECS.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "retention_rules": self.retention_rules()?,
            "blocklist_entries": self.conn().query_row("SELECT COUNT(*) FROM blocklist", [], |r| r.get::<_, i64>(0))?,
            "shadow_mode": self.shadow_mode()?,
            "torrent_enabled": self.torrent_enabled()?,
        }))
    }
}

pub(crate) async fn status(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let mut v = state
        .with_store(|s| s.status())?
        .map_err(ApiError::internal)?;
    let t = state.transcoding();
    v["host"] = json!({ "video_encoder": t.encoder, "max_video_transcodes": t.max_video, "max_audio_transcodes": t.max_audio });
    v["engines"] = state
        .with_store(|s| s.engines_status())?
        .map_err(ApiError::internal)?;
    // Reading the port never starts the engine.
    v["engines"]["torrent"]["listen_port"] = json!(crate::torrent_engine::listen_port(&state));
    Ok(api::ok(json!({ "status": v })))
}

pub(crate) async fn errors(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let list = state
        .with_store(|s| s.errors(&caller.effective.libraries))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "errors": list })))
}

pub(crate) async fn rules(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let v = state
        .with_store(|s| s.rules_overview())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "rules": v })))
}

/// Server-sent events from a per-connection channel; a slow listener loses old events, never
/// blocks the server.
struct EventStream(mpsc::Receiver<Result<Event, Infallible>>);

impl futures_core::Stream for EventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// Whether the listener behind `token` may still get this event. Rights are asked for every one:
/// the stream stays open for hours, and an account can be locked meanwhile. `None` ends it.
fn may_hear(state: &AppState, token: &str, remote: bool, event: &Value) -> Option<bool> {
    let caller = crate::access::caller_of(state, token).ok()??;
    if !caller.effective.has(Permission::AcquisitionManage)
        || remote && !caller.effective.has(Permission::Remote)
    {
        return None;
    }
    let libraries = &caller.effective.libraries;
    // Proposals carry only numbers; downloads and imports name what they load (D143).
    if *libraries == Libraries::All || event["type"] == "proposal" {
        return Some(true);
    }
    let data = &event["data"];
    state
        .with_store(|s| {
            let wish = match (data["wanted_id"].as_i64(), data["download_id"].as_i64()) {
                (None, Some(download)) => s.download(download)?.and_then(|d| d.wanted_id),
                (wish, _) => wish,
            };
            crate::commands::wish_in_scope(s, libraries, wish)
        })
        .ok()?
        .ok()
}

pub(crate) async fn events(
    State(state): State<AppState>,
    Extension(SessionToken(token)): Extension<SessionToken>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>> {
    let peer = connect.map(|Extension(ConnectInfo(a))| a.ip());
    let remote = crate::playback::is_remote(peer, &headers);
    let mut rx = state.events().subscribe();
    let (tx, out) = mpsc::channel(32);
    tokio::spawn(async move {
        let _ = tx
            .send(Ok(Event::default()
                .event("hello")
                .data(r#"{"schema_version":1}"#)))
            .await;
        loop {
            let event = tokio::select! {
                () = tx.closed() => return,
                event = rx.recv() => event,
            };
            match event {
                Ok(v) => {
                    match may_hear(&state, &token, remote, &v) {
                        Some(true) => {}
                        Some(false) => continue,
                        None => return,
                    }
                    let kind = v["type"].as_str().unwrap_or("event").to_owned();
                    let Ok(event) = Event::default().event(kind).json_data(&v) else {
                        continue;
                    };
                    if tx.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    Sse::new(EventStream(out)).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::http::StatusCode;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};

    use crate::server::testing::*;
    use crate::server::{AppState, router};
    use crate::store::Store;
    use crate::tools;

    const SECRET: &str = "geheim-indexer-schluessel-4711";

    /// Phase 9 acceptance: every agent tool maps to a real route whose answer meets the schema
    /// contract; proposals for a wish, a cleanup and a retry wait for a person; the agent key
    /// cannot approve any of them; status, errors and rules never carry a secret; events arrive
    /// over SSE.
    #[tokio::test(flavor = "multi_thread")]
    async fn agent_tools_status_and_events() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let state = AppState::new(store)
            .with_metadata(std::sync::Arc::new(crate::wanted::tests::FakeSource));
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let call = |method: &'static str, uri: String, token: String, body: Value| {
            let app = app.clone();
            async move { send(&app, request(method, &uri, Some(&token), body)).await }
        };

        let media = tempfile::tempdir().unwrap();
        let (status, body) = call(
            "POST",
            "/api/v1/libraries".into(),
            owner.clone(),
            json!({"name": "Filme", "kind": "movie", "path": media.path().display().to_string(),
                   "required_languages": ["ger"]}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = call(
            "POST",
            "/api/v1/retention/rules".into(),
            owner.clone(),
            json!({"name": "Gesehen"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let rule_id = body["rule"]["id"].as_i64().unwrap();
        let (status, body) = call(
            "POST",
            "/api/v1/indexers".into(),
            owner.clone(),
            json!({"name": "Kaputt", "protocol": "newznab", "url": "http://127.0.0.1:9",
                   "api_key": SECRET, "daily_limit": 10}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = call("POST", "/api/v1/download-clients".into(), owner.clone(),
            json!({"name": "SAB", "kind": "sabnzbd", "url": "http://127.0.0.1:9", "secret": SECRET})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        // A dead job and a failed indexer show up under errors.
        let dead = state
            .with_store(|s| -> i64 {
                let id = s.enqueue_job("rss", "rss-test", &json!({}), 0).unwrap();
                s.conn().execute(
                    "UPDATE job SET state = 'dead', last_error = 'connection refused', updated_at = ?2 WHERE id = ?1",
                    rusqlite::params![id, crate::auth::now()],
                ).unwrap();
                s.conn().execute("UPDATE indexer SET last_error = 'connection refused'", []).unwrap();
                id
            })
            .unwrap();

        let (_, key) = call(
            "POST",
            "/api/v1/me/agent-keys".into(),
            owner.clone(),
            json!({"name": "Hermes"}),
        )
        .await;
        let agent = key["token"].as_str().unwrap().to_owned();

        // Events: a listener of the owner sees the agent's proposal arrive.
        let response = send_raw(
            &app,
            request("GET", "/api/v1/events", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream")
        );
        let mut events = response.into_body();

        let mut wanted_id = None;
        for spec in tools::TOOLS {
            let args = match spec.name {
                "decision_explain" => json!({"wanted_id": wanted_id.unwrap_or(1)}),
                "retention_preview" | "propose_cleanup" => {
                    json!({"rule_id": rule_id, "reason": "Speicher knapp"})
                }
                "propose_wanted" => {
                    json!({"kind": "movie", "wikidata_id": "Q7", "reason": "Daniel mag Animationsfilme"})
                }
                "propose_retry" => json!({"job_id": dead, "reason": "Indexer wieder erreichbar"}),
                "library_search" | "files_unmatched" | "queue_status" | "rules_get"
                | "indexers_status" | "errors_list" | "journal_open" => json!({}),
                // Covered with real data in catalog_api's acceptance test.
                _ => continue,
            };
            let (method, uri, body) = tools::request_for(spec.name, &args).unwrap();
            let (status, value) = call(
                method,
                uri.clone(),
                agent.clone(),
                body.unwrap_or(Value::Null),
            )
            .await;
            assert!(status.is_success(), "{} {uri}: {status} {value}", spec.name);
            crate::contract::assert_tool_output(spec.name, &value);
            assert!(
                !value.to_string().contains(SECRET),
                "{} leaks the key",
                spec.name
            );
            if !spec.read_only {
                assert_eq!(value["command"]["state"], "proposed", "{}", spec.name);
                assert_eq!(value["command"]["via_agent"], true, "{}", spec.name);
            }
            match spec.name {
                "errors_list" => {
                    let sources: Vec<&str> = value["errors"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|e| e["source"].as_str().unwrap())
                        .collect();
                    assert!(
                        sources.contains(&"job") && sources.contains(&"indexer"),
                        "{value}"
                    );
                }
                "rules_get" => {
                    assert_eq!(
                        value["rules"]["libraries"][0]["required_languages"],
                        json!(["ger"])
                    );
                    assert_eq!(
                        value["rules"]["excluded_video_codecs"],
                        json!(["av1", "vvc"])
                    );
                }
                "propose_wanted" => wanted_id = value["command"]["id"].as_i64(),
                _ => {}
            }
        }

        // The proposal reached the listener as an event.
        let mut seen = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !seen.contains("event: proposal") && tokio::time::Instant::now() < deadline {
            if let Ok(Some(Ok(frame))) =
                tokio::time::timeout(Duration::from_secs(1), events.frame()).await
                && let Some(data) = frame.data_ref()
            {
                seen.push_str(&String::from_utf8_lossy(data));
            }
        }
        assert!(seen.contains("event: hello"), "{seen}");
        assert!(
            seen.contains("event: proposal") && seen.contains("\"kind\":\"wanted\""),
            "{seen}"
        );

        // The agent cannot approve anything: no tool, and every approve route answers 403.
        assert!(tools::TOOLS.iter().all(|t| !t.name.contains("approve")));
        let (_, open) = call(
            "GET",
            "/api/v1/commands?state=proposed".into(),
            agent.clone(),
            Value::Null,
        )
        .await;
        let open = open["commands"].as_array().unwrap().clone();
        assert_eq!(open.len(), 3, "{open:?}");
        for c in &open {
            let id = c["id"].as_i64().unwrap();
            for uri in [
                format!("/api/v1/commands/{id}/approve"),
                format!("/api/v1/requests/{id}/approve"),
                format!("/api/v1/commands/{id}/reject"),
            ] {
                let (status, body) = call("POST", uri.clone(), agent.clone(), Value::Null).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
                assert_eq!(body["error"]["code"], "agent_not_allowed");
            }
        }

        // A person approves: the wish is monitored, the dead job runs again.
        let wish = wanted_id.unwrap();
        let (status, body) = call(
            "POST",
            format!("/api/v1/commands/{wish}/approve"),
            owner.clone(),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["command"]["state"], "executed", "{body}");
        let (_, requests) =
            call("GET", "/api/v1/requests".into(), owner.clone(), Value::Null).await;
        assert!(requests.to_string().contains("Film Q7"), "{requests}");
        let retry = open.iter().find(|c| c["kind"] == "retry").unwrap()["id"]
            .as_i64()
            .unwrap();
        let (status, body) = call(
            "POST",
            format!("/api/v1/commands/{retry}/approve"),
            owner.clone(),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["command"]["state"], "executed", "{body}");
        // One new job (queued, or already run when the worker was quick); the dead row is settled.
        let (revived, settled): (i64, String) = state
            .with_store(|s| {
                s.conn()
                    .query_row(
                        "SELECT (SELECT COUNT(*) FROM job WHERE key = 'rss-test' AND id <> ?1),
                                (SELECT state FROM job WHERE id = ?1)",
                        [dead],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!((revived, settled.as_str()), (1, "done"));
        let (_, errors) = call("GET", "/api/v1/errors".into(), agent.clone(), Value::Null).await;
        assert!(
            !errors.to_string().contains("rss-test"),
            "retried job left the list: {errors}"
        );
        // The settled job cannot be proposed again.
        let (status, _) = call(
            "POST",
            "/api/v1/commands".into(),
            agent.clone(),
            json!({"kind": "retry", "job_id": dead, "reason": "nochmal"}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "the job is no longer dead");

        // Status for the operator: adapters without secrets, host limits.
        let (status, body) = call("GET", "/api/v1/status".into(), agent.clone(), Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let text = body.to_string();
        assert!(!text.contains(SECRET), "{text}");
        assert_eq!(body["status"]["indexers"][0]["has_api_key"], true);
        assert_eq!(body["status"]["download_clients"][0]["has_secret"], true);
        assert!(
            body["status"]["host"]["max_video_transcodes"].is_number(),
            "{body}"
        );
        assert!(body["status"]["jobs"]["pending"].is_number(), "{body}");
        let db = std::fs::read(dir.path().join("symmedia.db")).unwrap();
        assert!(!db.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));

        // Without acquisition.manage there is no status and no event stream.
        let guest = guest_token(&state);
        for uri in [
            "/api/v1/status",
            "/api/v1/errors",
            "/api/v1/rules",
            "/api/v1/events",
        ] {
            let (status, _) = call("GET", uri.into(), guest.clone(), Value::Null).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        }
    }

    fn guest_token(state: &AppState) -> String {
        let set = symmedia_domain::permissions::Template::WatchAndRequest.permission_set();
        let id = state
            .with_store(|s| {
                s.create_account("Gast", crate::accounts::AccountKind::Guest, "x", &set)
            })
            .unwrap()
            .unwrap();
        let token = crate::auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(id, &token))
            .unwrap()
            .unwrap();
        token
    }
}
