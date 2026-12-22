//! Agent keys (R20, R22, 02b): an account hands a key to a CLI or MCP client. The key reads
//! with at most the account's rights and may only propose changes; it never approves, never
//! manages and never signs in to the web. Tokens are shown once and stored as hashes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::ProfileRestriction;

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Prefix that tells agent keys apart from session tokens.
pub const TOKEN_PREFIX: &str = "smk_";

/// Routes an agent key may use besides reading (`GET /api/v1/...`): proposing, and the decision
/// preview, which only reads.
pub const AGENT_WRITE_ROUTES: &[(&str, &str)] = &[
    ("POST", "/api/v1/commands"),
    ("POST", "/api/v1/decisions/preview"),
];

/// GET routes closed to agent keys: minting guest watch invites, reading guest watch visits
/// (issue #79) and following a "Watch Now" wish, which no agent can start (#49).
pub const AGENT_DENIED_GET_ROUTES: &[&str] = &[
    "/api/v1/watch-now/{key}",
    "/api/v1/watch-sessions/{key}/invite",
    "/api/v1/foreign-views",
];

pub fn agent_may_use(method: &str, route: &str) -> bool {
    (method == "GET" && route.starts_with("/api/v1/") && !AGENT_DENIED_GET_ROUTES.contains(&route))
        || AGENT_WRITE_ROUTES.contains(&(method, route))
}

#[derive(Debug, Serialize)]
pub struct AgentKey {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

impl Store {
    /// Creates a key; returns its id and the token (shown once). `None` if the name is taken.
    pub fn create_agent_key(
        &self,
        account_id: i64,
        name: &str,
    ) -> Result<Option<(i64, String)>, StoreError> {
        let token = format!(
            "{TOKEN_PREFIX}{}",
            auth::new_token().map_err(|_| StoreError::SecretUnavailable)?
        );
        match self.conn().execute(
            "INSERT INTO agent_key (account_id, name, token_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![account_id, name, auth::token_hash(&token), auth::now()],
        ) {
            Ok(_) => Ok(Some((self.conn().last_insert_rowid(), token))),
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn agent_keys(&self, account_id: i64) -> Result<Vec<AgentKey>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, name, created_at, last_used_at FROM agent_key WHERE account_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([account_id], |r| {
            Ok(AgentKey {
                id: r.get(0)?,
                name: r.get(1)?,
                created_at: r.get(2)?,
                last_used_at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn delete_agent_key(&self, account_id: i64, id: i64) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "DELETE FROM agent_key WHERE id = ?1 AND account_id = ?2",
            params![id, account_id],
        )? == 1)
    }

    /// Resolves an agent key to a caller with the account's account-level rights.
    pub fn caller_for_agent_key(
        &self,
        token: &str,
        now: i64,
    ) -> Result<Option<Caller>, StoreError> {
        let hash = auth::token_hash(token);
        let row: Option<(i64, i64)> = self
            .conn()
            .query_row(
                "SELECT id, account_id FROM agent_key WHERE token_hash = ?1",
                [&hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((key_id, account_id)) = row else {
            return Ok(None);
        };
        let Some(account) = self.account_by_id(account_id)? else {
            return Ok(None);
        };
        if !account.usable_at(now) {
            return Ok(None);
        }
        self.conn().execute(
            "UPDATE agent_key SET last_used_at = ?2 WHERE id = ?1",
            params![key_id, now],
        )?;
        let effective = symmedia_domain::permissions::effective(
            &account.permissions,
            &ProfileRestriction {
                is_child: false,
                max_age: None,
            },
            &self.server_policy()?,
        );
        Ok(Some(Caller {
            account,
            profile: None,
            effective,
            agent_key: Some(key_id),
            device: None,
            is_child: false,
        }))
    }
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let keys = state
        .with_store(|s| s.agent_keys(caller.account.id))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "agent_keys": keys })))
}

#[derive(Deserialize)]
pub(crate) struct NewKey {
    name: String,
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<NewKey>,
) -> Result<Response, ApiError> {
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(ApiError::invalid("name must have 1 to 64 characters"));
    }
    let (id, token) = state
        .with_store(|s| s.create_agent_key(caller.account.id, name))?
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("name_taken", "a key with this name exists"))?;
    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "id": id, "name": name, "token": token })),
    )
        .into_response())
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    if state
        .with_store(|s| s.delete_agent_key(caller.account.id, id))?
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

    #[test]
    fn agents_read_and_propose_only() {
        assert!(agent_may_use("GET", "/api/v1/titles"));
        assert!(agent_may_use("POST", "/api/v1/commands"));
        assert!(!agent_may_use("POST", "/api/v1/commands/{key}/approve"));
        assert!(!agent_may_use("POST", "/api/v1/files/{key}/match"));
        assert!(!agent_may_use("POST", "/api/v1/me/agent-keys"));
        assert!(!agent_may_use("GET", "/manage/libraries"));
        assert!(!agent_may_use("GET", "/api/v1/watch-now/{key}"));
    }
}
