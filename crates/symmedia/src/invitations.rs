//! Invitations (R49): single use, expiring, revocable; tokens stored only as hashes.

use rusqlite::{ErrorCode, OptionalExtension, params};
use serde::Serialize;
use symmedia_domain::permissions::{PermissionSet, can_grant};

use crate::accounts::AccountKind;
use crate::auth;
use crate::store::{Store, StoreError};

#[derive(Clone, Debug, Serialize)]
pub struct Invitation {
    pub id: i64,
    pub kind: AccountKind,
    pub permissions: PermissionSet,
    pub note: Option<String>,
    pub created_by: Option<i64>,
    pub created_at: i64,
    pub expires_at: i64,
    pub accepted_by: Option<i64>,
    pub accepted_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvitationState {
    Open,
    Accepted,
    Revoked,
    Expired,
}

impl Invitation {
    pub fn state(&self, now: i64) -> InvitationState {
        if self.accepted_at.is_some() {
            InvitationState::Accepted
        } else if self.revoked_at.is_some() {
            InvitationState::Revoked
        } else if self.expires_at <= now {
            InvitationState::Expired
        } else {
            InvitationState::Open
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AcceptError {
    Invalid,
    NameTaken,
}

const COLUMNS: &str = "id, kind, permissions, note, created_by, created_at, expires_at, accepted_by, accepted_at, revoked_at";

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Invitation, String)> {
    let kind: String = row.get(1)?;
    Ok((
        Invitation {
            id: row.get(0)?,
            kind: if kind == "household" {
                AccountKind::Household
            } else {
                AccountKind::Guest
            },
            permissions: PermissionSet::default(),
            note: row.get(3)?,
            created_by: row.get(4)?,
            created_at: row.get(5)?,
            expires_at: row.get(6)?,
            accepted_by: row.get(7)?,
            accepted_at: row.get(8)?,
            revoked_at: row.get(9)?,
        },
        row.get(2)?,
    ))
}

fn finish((mut invitation, json): (Invitation, String)) -> Result<Invitation, StoreError> {
    invitation.permissions = serde_json::from_str(&json)?;
    Ok(invitation)
}

pub(crate) fn is_unique_violation(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(e, _) if e.code == ErrorCode::ConstraintViolation)
}

impl Store {
    pub fn create_invitation(
        &self,
        token: &str,
        kind: AccountKind,
        permissions: &PermissionSet,
        note: Option<&str>,
        created_by: i64,
        expires_at: i64,
    ) -> Result<i64, StoreError> {
        let kind = if kind == AccountKind::Household {
            "household"
        } else {
            "guest"
        };
        self.conn().execute(
            "INSERT INTO invitation (token_hash, kind, permissions, note, created_by, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                auth::token_hash(token),
                kind,
                serde_json::to_string(permissions)?,
                note,
                created_by,
                auth::now(),
                expires_at
            ],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    pub fn list_invitations(&self) -> Result<Vec<Invitation>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {COLUMNS} FROM invitation ORDER BY id DESC"
        ))?;
        let rows = stmt.query_map([], from_row)?;
        rows.map(|row| finish(row?)).collect()
    }

    /// The invitation behind a token while it can be accepted. It hands on rights of its creator
    /// and ends with them: when that account is gone, cannot sign in or lost the rights itself.
    /// With remote access on none makes an account with management rights, which would need a
    /// second factor first (D50).
    pub fn open_invitation(&self, token: &str, now: i64) -> Result<Option<Invitation>, StoreError> {
        let invitation = self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM invitation WHERE token_hash = ?1"),
                [auth::token_hash(token)],
                from_row,
            )
            .optional()?
            .map(finish)
            .transpose()?
            .filter(|i| i.state(now) == InvitationState::Open);
        let Some(invitation) = invitation else {
            return Ok(None);
        };
        let creator = match invitation.created_by {
            Some(id) => self.account_by_id(id)?,
            None => None,
        };
        let granted = creator.is_some_and(|c| {
            c.usable_at(now) && can_grant(&c.permissions, false, &invitation.permissions).is_ok()
        });
        let remote = self.server_policy()?.remote_access_enabled;
        Ok(
            (granted && !invitation.permissions.requires_second_factor(remote))
                .then_some(invitation),
        )
    }

    /// Returns false if the invitation is unknown or no longer open.
    pub fn revoke_invitation(&self, id: i64, now: i64) -> Result<bool, StoreError> {
        let changed = self.conn().execute(
            "UPDATE invitation SET revoked_at = ?2
             WHERE id = ?1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > ?2",
            params![id, now],
        )?;
        Ok(changed == 1)
    }

    /// Atomically turns an open invitation into an account with exactly its permission set.
    pub fn accept_invitation(
        &self,
        token: &str,
        name: &str,
        password_hash: &str,
        now: i64,
    ) -> Result<Result<i64, AcceptError>, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let Some(invitation) = self.open_invitation(token, now)? else {
            return Ok(Err(AcceptError::Invalid));
        };
        let account_id = match crate::accounts::insert_account(
            &tx,
            name,
            invitation.kind,
            password_hash,
            &invitation.permissions,
        ) {
            Ok(id) => id,
            Err(StoreError::Query(e)) if is_unique_violation(&e) => {
                return Ok(Err(AcceptError::NameTaken));
            }
            Err(e) => return Err(e),
        };
        tx.execute(
            "UPDATE invitation SET accepted_by = ?2, accepted_at = ?3 WHERE id = ?1",
            params![invitation.id, account_id, now],
        )?;
        tx.commit()?;
        Ok(Ok(account_id))
    }
}

#[cfg(test)]
mod tests {
    use symmedia_domain::permissions::Template;

    use super::*;

    fn store_with_owner() -> (tempfile::TempDir, Store, i64) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let owner = store
            .create_account(
                "Daniel",
                AccountKind::Owner,
                "h",
                &Template::Owner.permission_set(),
            )
            .unwrap();
        (dir, store, owner)
    }

    #[test]
    fn accept_once_with_exact_permissions() {
        let (_dir, store, owner) = store_with_owner();
        let set = Template::WatchAndRequest.permission_set();
        let now = auth::now();
        store
            .create_invitation(
                "tok",
                AccountKind::Guest,
                &set,
                Some("Tante"),
                owner,
                now + 60,
            )
            .unwrap();
        let id = store
            .accept_invitation("tok", "Tante", "h", now)
            .unwrap()
            .unwrap();
        let account = store.account_by_id(id).unwrap().unwrap();
        assert_eq!(account.permissions, set);
        assert_eq!(account.kind, AccountKind::Guest);
        assert_eq!(
            store.accept_invitation("tok", "Onkel", "h", now).unwrap(),
            Err(AcceptError::Invalid)
        );
        let listed = store.list_invitations().unwrap();
        assert_eq!(listed[0].state(now), InvitationState::Accepted);
        assert_eq!(listed[0].accepted_by, Some(id));
    }

    #[test]
    fn expired_revoked_and_unknown_are_invalid() {
        let (_dir, store, owner) = store_with_owner();
        let set = Template::WatchOnly.permission_set();
        let now = auth::now();
        store
            .create_invitation("old", AccountKind::Guest, &set, None, owner, now - 1)
            .unwrap();
        let id = store
            .create_invitation("rev", AccountKind::Guest, &set, None, owner, now + 60)
            .unwrap();
        assert!(store.revoke_invitation(id, now).unwrap());
        assert!(!store.revoke_invitation(id, now).unwrap());
        for token in ["old", "rev", "unknown"] {
            assert_eq!(
                store.accept_invitation(token, "Gast", "h", now).unwrap(),
                Err(AcceptError::Invalid)
            );
        }
    }

    #[test]
    fn taken_name_keeps_invitation_open() {
        let (_dir, store, owner) = store_with_owner();
        let set = Template::WatchOnly.permission_set();
        let now = auth::now();
        store
            .create_invitation("tok", AccountKind::Guest, &set, None, owner, now + 60)
            .unwrap();
        assert_eq!(
            store.accept_invitation("tok", "daniel", "h", now).unwrap(),
            Err(AcceptError::NameTaken)
        );
        assert!(
            store
                .accept_invitation("tok", "Gast", "h", now)
                .unwrap()
                .is_ok()
        );
    }
}
