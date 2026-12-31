//! Command core (ADR 0003, R20). A proposal names an action, its parameters and a reason; it
//! runs only after a human with the matching right approves it in a web session. Agent keys
//! may propose and read, never approve (enforced in `access`, tested in the rights matrix).
//! Kinds: `match` (Zuordnungsvorschlag), `cleanup` (Aufräumen nach einer Regel), `wanted`
//! (Wunsch, M2a phase 9), `retry` (eine Suche oder einen toten Job wiederholen) and `remove`
//! (Dateien eines Titels in den Papierkorb, see `remove`) and `grab` (eine abgelehnte
//! Veröffentlichung trotzdem holen, issue #100). Who may decide depends on the kind
//! ([`decide_right`]).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access::Access;
use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::catalog_api;
use crate::server::AppState;
use crate::store::{Store, StoreError};
use symmedia_domain::permissions::{Libraries, Permission};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct MatchPayload {
    pub file_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wikidata_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tvmaze_id: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Command {
    pub id: i64,
    pub kind: String,
    pub state: String,
    pub reason: String,
    pub payload: Value,
    pub proposed_by: Option<String>,
    pub via_agent: bool,
    pub created_at: i64,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub result: Option<Value>,
}

const COLUMNS: &str =
    "c.id, c.kind, c.state, c.reason, c.payload, a.name, c.agent_key_name IS NOT NULL,
    c.created_at, d.name, c.decided_at, c.result";
const FROM: &str = "FROM command c LEFT JOIN account a ON a.id = c.account_id
    LEFT JOIN account d ON d.id = c.decided_by";

fn command_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Command> {
    let payload: String = r.get(4)?;
    let mut payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
    let result: Option<String> = r.get(10)?;
    let kind: String = r.get(1)?;
    // Older ones were stored with the password that some release names carry.
    if kind == "grab"
        && let Some(name) = payload["name"].as_str()
    {
        payload["name"] = crate::nzb::split_password(name).0.into();
    }
    Ok(Command {
        id: r.get(0)?,
        kind,
        state: r.get(2)?,
        reason: r.get(3)?,
        payload,
        proposed_by: r.get(5)?,
        via_agent: r.get(6)?,
        created_at: r.get(7)?,
        decided_by: r.get(8)?,
        decided_at: r.get(9)?,
        result: result.and_then(|s| serde_json::from_str(&s).ok()),
    })
}

impl Store {
    pub fn propose(
        &self,
        kind: &str,
        payload: &Value,
        reason: &str,
        account_id: i64,
        agent_key_id: Option<i64>,
    ) -> Result<i64, StoreError> {
        self.conn().execute(
            "INSERT INTO command (kind, payload, reason, account_id, agent_key_id, agent_key_name, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT name FROM agent_key WHERE id = ?5), ?6)",
            params![
                kind,
                payload.to_string(),
                reason,
                account_id,
                agent_key_id,
                auth::now()
            ],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    pub fn command(&self, id: i64) -> Result<Option<Command>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} {FROM} WHERE c.id = ?1"),
                [id],
                command_from_row,
            )
            .optional()?)
    }

    pub fn commands(&self, state: Option<&str>) -> Result<Vec<Command>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {COLUMNS} {FROM} WHERE ?1 IS NULL OR c.state = ?1 ORDER BY c.id DESC LIMIT 500"
        ))?;
        let rows = stmt.query_map([state], command_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn command_account(&self, id: i64) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn()
            .query_row("SELECT account_id FROM command WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten())
    }

    /// Moves a command from `from` to `to` exactly once; false if it is no longer in `from`.
    pub fn transition(
        &self,
        id: i64,
        from: &str,
        to: &str,
        decided_by: i64,
        result: Option<&Value>,
    ) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "UPDATE command SET state = ?3, decided_by = ?4, decided_at = ?5, result = ?6
             WHERE id = ?1 AND state = ?2",
            params![
                id,
                from,
                to,
                decided_by,
                auth::now(),
                result.map(Value::to_string)
            ],
        )? == 1)
    }
}

/// The right that decides a proposal of this kind on top of the route's `library.edit`;
/// `None` for `match`, whose scope is the file's library.
fn decide_right(kind: &str) -> Option<Permission> {
    match kind {
        "cleanup" => Some(Permission::LibraryDelete),
        "wanted" => Some(Permission::Approve),
        "retry" => Some(Permission::AcquisitionManage),
        "remove" => Some(Permission::LibraryDelete),
        "grab" => Some(Permission::AcquisitionManage),
        _ => None,
    }
}

/// A command is visible if the caller may act on its file; agents see only their account's.
fn visible(s: &Store, caller: &Caller, command: &Command) -> Result<bool, StoreError> {
    if caller.agent_key.is_some() && s.command_account(command.id)? != Some(caller.account.id) {
        return Ok(false);
    }
    let libraries = &caller.effective.libraries;
    if command.kind == "cleanup"
        && !crate::retention::proposal_in_scope(s, libraries, &command.payload)?
        || command.kind == "remove"
            && !crate::remove::proposal_in_scope(libraries, &command.payload)
        || command.kind == "retry" && !retry_in_scope(s, libraries, &command.payload)?
        || command.kind == "grab"
            && !decision_in_scope(s, libraries, command.payload["decision_id"].as_i64())?
    {
        return Ok(false);
    }
    if let Some(right) = decide_right(&command.kind) {
        return Ok(caller.effective.has(right)
            || s.command_account(command.id)? == Some(caller.account.id));
    }
    let file_id = command.payload["file_id"].as_i64().unwrap_or(-1);
    Ok(s.file_library(file_id)?
        .is_some_and(|library| caller.effective.libraries.allows(library)))
}

/// Whether an account with these libraries may see and decide this `retry`: of a wish or a job.
fn retry_in_scope(s: &Store, libraries: &Libraries, payload: &Value) -> Result<bool, StoreError> {
    let Some(wish) = payload["wanted_id"].as_i64() else {
        return job_in_scope(s, libraries, payload["job_id"].as_i64());
    };
    wish_in_scope(s, libraries, Some(wish))
}

/// Whether an account with these libraries may see and steer what is loaded for a wish: with a
/// library limit only what goes to a library they may use (D143).
pub(crate) fn wish_in_scope(
    s: &Store,
    libraries: &Libraries,
    wish: Option<i64>,
) -> Result<bool, StoreError> {
    if *libraries == Libraries::All {
        return Ok(true);
    }
    Ok(match wish {
        Some(wish) => {
            crate::import::library_of_wish(s, wish)?.is_some_and(|id| libraries.allows(id))
        }
        None => false,
    })
}

/// [`wish_in_scope`] for a release found for a wish.
pub(crate) fn decision_in_scope(
    s: &Store,
    libraries: &Libraries,
    decision: Option<i64>,
) -> Result<bool, StoreError> {
    if *libraries == Libraries::All {
        return Ok(true);
    }
    let wish: Option<Option<i64>> = s
        .conn()
        .query_row(
            "SELECT wanted_id FROM release_decision WHERE id = ?1",
            [decision],
            |r| r.get(0),
        )
        .optional()?;
    wish_in_scope(s, libraries, wish.flatten())
}

/// Whether a job may be seen and repeated: by an account without a library limit always, by one
/// with a limit only when the job works on a library they may use. An import or a search works on
/// the library of its wish; what names none (a sweep, a feed) is not for them.
pub(crate) fn job_in_scope(
    s: &Store,
    libraries: &Libraries,
    job: Option<i64>,
) -> Result<bool, StoreError> {
    if *libraries == Libraries::All {
        return Ok(true);
    }
    let named: Option<(Option<i64>, Option<i64>)> = s
        .conn()
        .query_row(
            "SELECT payload ->> '$.library_id',
                    COALESCE(payload ->> '$.wanted_id',
                             (SELECT wanted_id FROM download
                              WHERE id = job.payload ->> '$.download_id'))
             FROM job WHERE id = ?1",
            [job],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let library = match named {
        Some((Some(library), _)) => Some(library),
        Some((None, Some(wish))) => crate::import::library_of_wish(s, wish)?,
        _ => None,
    };
    Ok(library.is_some_and(|id| libraries.allows(id)))
}

/// The kinds without a page of their own, decided on the proposals page (#80): matches are on
/// the libraries page, wishes on the requests page.
const PAGE_KINDS: [&str; 4] = ["cleanup", "remove", "retry", "grab"];

/// Whether this person may use the approve route at all; agent keys never do (ADR 0003).
fn may_approve(caller: &Caller) -> bool {
    let route = crate::access::lookup("POST", "/api/v1/commands/{key}/approve");
    caller.agent_key.is_none()
        && matches!(route, Some(Access::Requires(right)) if caller.effective.has(right))
}

/// Whether this person may approve and reject this proposal of the proposals page: the right of
/// the route, the right of the kind and what [`visible`] lets them see.
pub(crate) fn may_decide(
    s: &Store,
    caller: &Caller,
    command: &Command,
) -> Result<bool, StoreError> {
    Ok(may_approve(caller)
        && PAGE_KINDS.contains(&command.kind.as_str())
        && decide_right(&command.kind).is_some_and(|right| caller.effective.has(right))
        && visible(s, caller, command)?)
}

/// The open proposals of the proposals page that wait for this person, newest first.
pub(crate) fn open_decisions(s: &Store, caller: &Caller) -> Result<Vec<Command>, StoreError> {
    if !may_approve(caller) {
        return Ok(Vec::new());
    }
    let kinds = PAGE_KINDS.map(|k| format!("'{k}'")).join(", ");
    let mut stmt = s.conn().prepare(&format!(
        "SELECT {COLUMNS} {FROM} WHERE c.state = 'proposed' AND c.kind IN ({kinds})
         ORDER BY c.id DESC"
    ))?;
    let mut out = Vec::new();
    for command in stmt.query_map([], command_from_row)? {
        let command = command?;
        // The limit counts what this person may decide: others' proposals do not hide theirs.
        if may_decide(s, caller, &command)? {
            out.push(command);
        }
        if out.len() == 500 {
            break;
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
pub(crate) struct Proposal {
    kind: String,
    reason: String,
    #[serde(flatten)]
    payload: Value,
}

fn propose_match(
    state: &AppState,
    caller: &Caller,
    payload: Value,
    reason: &str,
) -> Result<i64, ApiError> {
    let payload: MatchPayload =
        serde_json::from_value(payload).map_err(|e| ApiError::invalid(e.to_string()))?;
    let scope = caller.effective.libraries.clone();
    state.with_store(|s| -> Result<i64, ApiError> {
        let library = s
            .file_library(payload.file_id)
            .map_err(ApiError::internal)?
            .filter(|l| scope.allows(*l))
            .ok_or_else(ApiError::not_found)?;
        let kind = s
            .library(library, &scope)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?
            .kind;
        catalog_api::source_id(kind, payload.wikidata_id.as_deref(), payload.tvmaze_id)?;
        s.propose(
            "match",
            &serde_json::to_value(&payload).map_err(ApiError::internal)?,
            reason,
            caller.account.id,
            caller.agent_key,
        )
        .map_err(ApiError::internal)
    })?
}

pub(crate) async fn propose(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<Proposal>,
) -> Result<Response, ApiError> {
    let reason = body.reason.trim();
    if reason.is_empty() || reason.chars().count() > 2000 {
        return Err(ApiError::invalid("reason must have 1 to 2000 characters"));
    }
    let id = match body.kind.as_str() {
        "match" => propose_match(&state, &caller, body.payload, reason)?,
        "cleanup" => {
            let rule_id = body.payload["rule_id"]
                .as_i64()
                .ok_or_else(|| ApiError::invalid("rule_id missing"))?;
            state.with_store(|s| -> Result<i64, ApiError> {
                let libraries = &caller.effective.libraries;
                let payload = crate::retention::cleanup_payload(s, libraries, rule_id)?;
                s.propose(
                    "cleanup",
                    &payload,
                    reason,
                    caller.account.id,
                    caller.agent_key,
                )
                .map_err(ApiError::internal)
            })??
        }
        "wanted" => crate::wanted::propose_wish(&state, &caller, body.payload, reason).await?,
        "retry" => state.with_store(|s| -> Result<i64, ApiError> {
            let payload = retry_payload(s, &body.payload)?;
            let libraries = &caller.effective.libraries;
            if !retry_in_scope(s, libraries, &payload).map_err(ApiError::internal)? {
                return Err(ApiError::not_found());
            }
            s.propose(
                "retry",
                &payload,
                reason,
                caller.account.id,
                caller.agent_key,
            )
            .map_err(ApiError::internal)
        })??,
        "remove" => crate::remove::propose(&state, &caller, body.payload, reason)?,
        "grab" => crate::downloads::propose_grab(&state, &caller, body.payload, reason)?,
        _ => {
            return Err(ApiError::invalid(
                "kind must be match, cleanup, wanted, retry, remove or grab",
            ));
        }
    };
    crate::status::emit(
        &state,
        "proposal",
        json!({ "command_id": id, "kind": body.kind }),
    );
    let command = state
        .with_store(|s| s.command(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    Ok((StatusCode::CREATED, api::ok(json!({ "command": command }))).into_response())
}

#[derive(Deserialize)]
pub(crate) struct ListQuery {
    state: Option<String>,
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let filter = match query.state.as_deref() {
        None | Some("") => None,
        Some(s @ ("proposed" | "running" | "executed" | "rejected" | "failed")) => {
            Some(s.to_owned())
        }
        Some(_) => {
            return Err(ApiError::invalid(
                "state must be proposed, running, executed, rejected or failed",
            ));
        }
    };
    let commands = state.with_store(|s| -> Result<Vec<Command>, StoreError> {
        let mut out = Vec::new();
        for c in s.commands(filter.as_deref())? {
            if visible(s, &caller, &c)? {
                out.push(c);
            }
        }
        Ok(out)
    })?;
    Ok(api::ok(
        json!({ "commands": commands.map_err(ApiError::internal)? }),
    ))
}

fn load_visible(state: &AppState, caller: &Caller, key: &str) -> Result<Command, ApiError> {
    let id = api::parse_id(key)?;
    state.with_store(|s| -> Result<Command, ApiError> {
        let command = s
            .command(id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if visible(s, caller, &command).map_err(ApiError::internal)? {
            Ok(command)
        } else {
            Err(ApiError::not_found())
        }
    })?
}

pub(crate) async fn get(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let command = load_visible(&state, &caller, &key)?;
    Ok(api::ok(json!({ "command": command })))
}

pub(crate) fn already_decided() -> ApiError {
    ApiError::conflict("command_decided", "this proposal was already decided")
}

/// For proposals of older versions: they do not say what the files were like.
pub(crate) fn proposal_outdated() -> ApiError {
    ApiError::conflict(
        "proposal_outdated",
        "this proposal does not describe its files; propose it again",
    )
}

/// Approves and executes a proposal. Runs the same code path as a manual confirmation.
pub(crate) async fn approve(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let command = load_visible(&state, &caller, &key)?;
    if let Some(right) = decide_right(&command.kind)
        && !caller.effective.has(right)
    {
        return Err(ApiError::forbidden());
    }
    match command.kind.as_str() {
        "cleanup" => return approve_cleanup(state, caller, command, key).await,
        "wanted" => return approve_wish(state, caller, command).await,
        "retry" => return approve_retry(state, caller, command).await,
        "remove" => return approve_remove(state, caller, command).await,
        "grab" => {
            crate::downloads::claim_and_grab(
                &state,
                command.id,
                caller.account.id,
                &command.payload,
            )
            .await?;
            return decided_response(&state, command.id);
        }
        _ => {}
    }
    let payload: MatchPayload =
        serde_json::from_value(command.payload.clone()).map_err(ApiError::internal)?;
    // Claim first, so two approvals never both execute.
    let claimed = state
        .with_store(|s| s.transition(command.id, "proposed", "running", caller.account.id, None))?
        .map_err(ApiError::internal)?;
    if !claimed {
        return Err(already_decided());
    }
    // Execute and record in a task of its own: a client that disconnects mid-request must not
    // leave a half-done command behind (axum drops the handler future on disconnect).
    let worker = state.clone();
    let scope = caller.effective.libraries.clone();
    let (id, by) = (command.id, caller.account.id);
    tokio::spawn(async move {
        let outcome = catalog_api::apply_match(
            &worker,
            &scope,
            payload.file_id,
            payload.wikidata_id,
            payload.tvmaze_id,
        )
        .await;
        let (final_state, result) = match &outcome {
            Ok(value) => ("executed", value.clone()),
            Err(e) => (
                "failed",
                json!({ "code": e.code(), "message": e.message() }),
            ),
        };
        let _ = worker.with_store(|s| s.transition(id, "running", final_state, by, Some(&result)));
    })
    .await
    .map_err(ApiError::internal)?;
    let command = load_visible(&state, &caller, &key)?;
    Ok(api::ok(json!({ "command": command })))
}

/// Cleanup needs `library.delete` on top of the route's right; it runs on a blocking thread
/// in a task of its own, like a match.
async fn approve_cleanup(
    state: AppState,
    caller: Caller,
    command: Command,
    key: String,
) -> Result<Json<Value>, ApiError> {
    if !caller
        .effective
        .has(symmedia_domain::permissions::Permission::LibraryDelete)
    {
        return Err(ApiError::forbidden());
    }
    let claimed = state
        .with_store(|s| s.transition(command.id, "proposed", "running", caller.account.id, None))?
        .map_err(ApiError::internal)?;
    if !claimed {
        return Err(already_decided());
    }
    let worker = state.clone();
    let (id, by) = (command.id, caller.account.id);
    tokio::task::spawn_blocking(move || {
        let outcome = crate::retention::approve_cleanup(&worker, &caller, &command.payload);
        let (final_state, result) = match &outcome {
            Ok(value) => ("executed", value.clone()),
            Err(e) => (
                "failed",
                json!({ "code": e.code(), "message": e.message() }),
            ),
        };
        let _ = worker.with_store(|s| s.transition(id, "running", final_state, by, Some(&result)));
    })
    .await
    .map_err(ApiError::internal)?;
    let command = state
        .with_store(|s| s.command(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let _ = key;
    Ok(api::ok(json!({ "command": command })))
}

/// A `remove` proposal (files of a title to the trash): needs `library.delete`, checked in
/// `approve`; runs on the approver's library scope.
async fn approve_remove(
    state: AppState,
    caller: Caller,
    command: Command,
) -> Result<Json<Value>, ApiError> {
    crate::remove::claim_and_run(
        &state,
        command.id,
        caller.account.id,
        caller.effective.libraries.clone(),
        command.payload.clone(),
    )
    .await?;
    decided_response(&state, command.id)
}

/// A wish proposed by an agent: the same path as approving it under "Anfragen".
async fn approve_wish(
    state: AppState,
    caller: Caller,
    command: Command,
) -> Result<Json<Value>, ApiError> {
    let wanted = state
        .with_store(|s| s.approve_wish_for(command.id, &caller))??
        .ok_or_else(already_decided)?
        .map_err(|c| c.error())?;
    crate::indexers::enqueue_search(&state, wanted);
    decided_response(&state, command.id)
}

/// What a `retry` proposal repeats: the search for a wish or a dead job. Validated when
/// proposed, so a person approves something that exists.
pub(crate) fn retry_payload(s: &Store, payload: &Value) -> Result<Value, ApiError> {
    if let Some(id) = payload["wanted_id"].as_i64() {
        let state: Option<String> = s
            .conn()
            .query_row("SELECT state FROM wanted WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map_err(ApiError::internal)?;
        return match state.as_deref() {
            Some("monitored" | "downloading") => Ok(json!({ "wanted_id": id })),
            Some(_) => Err(ApiError::invalid("this wish is not monitored")),
            None => Err(ApiError::not_found()),
        };
    }
    if let Some(id) = payload["job_id"].as_i64() {
        let row: Option<(String, String)> = s
            .conn()
            .query_row("SELECT kind, state FROM job WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(ApiError::internal)?;
        return match row {
            Some((kind, state)) if state == "dead" => Ok(json!({ "job_id": id, "job_kind": kind })),
            Some(_) => Err(ApiError::invalid("only a dead job can be retried")),
            None => Err(ApiError::not_found()),
        };
    }
    Err(ApiError::invalid("retry needs wanted_id or job_id"))
}

async fn approve_retry(
    state: AppState,
    caller: Caller,
    command: Command,
) -> Result<Json<Value>, ApiError> {
    let claimed = state
        .with_store(|s| s.transition(command.id, "proposed", "running", caller.account.id, None))?
        .map_err(ApiError::internal)?;
    if !claimed {
        return Err(already_decided());
    }
    let outcome = state.with_store(|s| -> Result<Value, ApiError> {
        // Still valid? The wish may be available or the job retried meanwhile.
        let payload = retry_payload(s, &command.payload)?;
        if let Some(id) = payload["job_id"].as_i64() {
            let (kind, key, job): (String, String, String) = s
                .conn()
                .query_row(
                    "SELECT kind, key, payload FROM job WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(ApiError::internal)?;
            let job: Value = serde_json::from_str(&job).map_err(ApiError::internal)?;
            let new = s
                .enqueue_job(&kind, &key, &job, auth::now())
                .map_err(ApiError::internal)?;
            // The dead row is settled, so it leaves the error list and cannot be retried twice.
            s.conn()
                .execute(
                    "UPDATE job SET state = 'done', result = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, json!({ "retried_as": new }).to_string(), auth::now()],
                )
                .map_err(ApiError::internal)?;
            return Ok(json!({ "job_id": new }));
        }
        Ok(payload)
    })?;
    let (final_state, result) = match &outcome {
        Ok(value) => ("executed", value.clone()),
        Err(e) => (
            "failed",
            json!({ "code": e.code(), "message": e.message() }),
        ),
    };
    state
        .with_store(|s| {
            s.transition(
                command.id,
                "running",
                final_state,
                caller.account.id,
                Some(&result),
            )
        })?
        .map_err(ApiError::internal)?;
    if let Ok(value) = &outcome {
        if let Some(id) = value["wanted_id"].as_i64() {
            crate::indexers::enqueue_search(&state, id);
        } else {
            crate::jobs::wake(&state);
        }
    }
    decided_response(&state, command.id)
}

fn decided_response(state: &AppState, id: i64) -> Result<Json<Value>, ApiError> {
    let command = state
        .with_store(|s| s.command(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    crate::status::emit(
        state,
        "proposal",
        json!({ "command_id": id, "kind": command.kind, "state": command.state }),
    );
    Ok(api::ok(json!({ "command": command })))
}

pub(crate) async fn reject(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let command = load_visible(&state, &caller, &key)?;
    if let Some(right) = decide_right(&command.kind)
        && !caller.effective.has(right)
    {
        return Err(ApiError::forbidden());
    }
    let decided = state.with_store(|s| -> Result<bool, ApiError> {
        s.check_wish_decision_scope(command.id, &caller)?;
        s.transition(command.id, "proposed", "rejected", caller.account.id, None)
            .map_err(ApiError::internal)
    })??;
    if !decided {
        return Err(already_decided());
    }
    let command = load_visible(&state, &caller, &key)?;
    Ok(api::ok(json!({ "command": command })))
}
