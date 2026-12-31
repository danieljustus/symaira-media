//! Account, profile and session persistence (ADR 0011).

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use symmedia_domain::permissions::{PermissionSet, ProfileRestriction, ServerPolicy};

use crate::api::ApiError;
use crate::auth;
use crate::store::{Store, StoreError};

pub const SESSION_TTL_SECS: i64 = 30 * 24 * 3600;
pub const MAX_FAILED_LOGINS: i64 = 10;
pub const LOCK_SECS: i64 = 15 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    Owner,
    Household,
    Guest,
}

impl AccountKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Household => "household",
            Self::Guest => "guest",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "owner" => Self::Owner,
            "household" => Self::Household,
            _ => Self::Guest,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub kind: AccountKind,
    #[serde(skip)]
    pub password_hash: String,
    #[serde(skip)]
    pub active: bool,
    #[serde(skip)]
    pub expires_at: Option<i64>,
    pub permissions: PermissionSet,
    /// Advanced view in the web interface (D76); display only, never a right.
    pub advanced_ui: bool,
}

impl Account {
    /// Disabled or expired accounts are treated as unauthenticated everywhere (R53).
    pub fn usable_at(&self, now: i64) -> bool {
        self.active && self.expires_at.is_none_or(|t| t > now)
    }
}

/// Who is calling: the account plus its effective rights for this session.
#[derive(Clone, Debug)]
pub struct Caller {
    pub account: Account,
    pub profile: Option<i64>,
    pub effective: PermissionSet,
    /// Set when the request carries an agent key instead of a session (read and propose only).
    pub agent_key: Option<i64>,
    /// Set when the session belongs to a paired app device (watch and request only, D34).
    pub device: Option<i64>,
    /// True when the active profile of this session is a child profile (R14, D22).
    pub is_child: bool,
}

impl Caller {
    /// The active profile, for what belongs to one.
    pub fn need_profile(&self) -> Result<i64, ApiError> {
        self.profile
            .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))
    }
}

const ACCOUNT_COLUMNS: &str =
    "id, name, kind, password_hash, status, expires_at, permissions, advanced_ui";

fn account_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Account, String)> {
    let status: String = row.get(4)?;
    let kind: String = row.get(2)?;
    Ok((
        Account {
            id: row.get(0)?,
            name: row.get(1)?,
            kind: AccountKind::parse(&kind),
            password_hash: row.get(3)?,
            active: status == "active",
            expires_at: row.get(5)?,
            permissions: PermissionSet::default(),
            advanced_ui: row.get(7)?,
        },
        row.get(6)?,
    ))
}

fn finish(row: Option<(Account, String)>) -> Result<Option<Account>, StoreError> {
    row.map(|(mut account, json)| {
        account.permissions = serde_json::from_str(&json)?;
        Ok(account)
    })
    .transpose()
}

/// Inserts an account plus its default profile on an open transaction.
pub(crate) fn insert_account(
    conn: &rusqlite::Connection,
    name: &str,
    kind: AccountKind,
    password_hash: &str,
    permissions: &PermissionSet,
) -> Result<i64, StoreError> {
    conn.execute(
        "INSERT INTO account (name, kind, password_hash, permissions, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, kind.as_str(), password_hash, serde_json::to_string(permissions)?, auth::now()],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO profile (account_id, name) VALUES (?1, ?2)",
        params![id, name],
    )?;
    Ok(id)
}

impl Store {
    pub fn owner_exists(&self) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .query_row("SELECT 1 FROM account WHERE kind = 'owner'", [], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// Creates an account with a default profile of the same name. Returns the account id.
    pub fn create_account(
        &self,
        name: &str,
        kind: AccountKind,
        password_hash: &str,
        permissions: &PermissionSet,
    ) -> Result<i64, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let id = insert_account(&tx, name, kind, password_hash, permissions)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn account_by_name(&self, name: &str) -> Result<Option<Account>, StoreError> {
        let row = self
            .conn()
            .query_row(
                &format!("SELECT {ACCOUNT_COLUMNS} FROM account WHERE name = ?1"),
                [name],
                account_from_row,
            )
            .optional()?;
        finish(row)
    }

    /// Failed logins count up; the tenth locks the account for [`LOCK_SECS`] and resets the counter.
    pub fn record_login(&self, account_id: i64, success: bool) -> Result<(), StoreError> {
        if success {
            self.conn().execute(
                "UPDATE account SET failed_logins = 0, locked_until = NULL WHERE id = ?1",
                [account_id],
            )?;
        } else {
            self.conn().execute(
                "UPDATE account SET
                    locked_until = CASE WHEN failed_logins + 1 >= ?2 THEN ?3 ELSE locked_until END,
                    failed_logins = CASE WHEN failed_logins + 1 >= ?2 THEN 0 ELSE failed_logins + 1 END
                 WHERE id = ?1",
                params![account_id, MAX_FAILED_LOGINS, auth::now() + LOCK_SECS],
            )?;
        }
        Ok(())
    }

    pub fn is_locked(&self, account_id: i64, now: i64) -> Result<bool, StoreError> {
        let until: Option<i64> = self.conn().query_row(
            "SELECT locked_until FROM account WHERE id = ?1",
            [account_id],
            |row| row.get(0),
        )?;
        Ok(until.is_some_and(|t| t > now))
    }

    pub fn create_session(&self, account_id: i64, token: &str) -> Result<(), StoreError> {
        let now = auth::now();
        let profile: Option<i64> = self
            .conn()
            .query_row(
                "SELECT id FROM profile WHERE account_id = ?1 ORDER BY id LIMIT 1",
                [account_id],
                |row| row.get(0),
            )
            .optional()?;
        self.conn().execute(
            "INSERT INTO session (token_hash, account_id, profile_id, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![auth::token_hash(token), account_id, profile, now, now + SESSION_TTL_SECS],
        )?;
        Ok(())
    }

    /// Ends a session; a device session takes its device with it (signing out in the app).
    pub fn delete_session(&self, token: &str) -> Result<(), StoreError> {
        let hash = auth::token_hash(token);
        self.conn().execute(
            "DELETE FROM device WHERE id = (SELECT device_id FROM session WHERE token_hash = ?1)",
            [&hash],
        )?;
        self.conn()
            .execute("DELETE FROM session WHERE token_hash = ?1", [&hash])?;
        Ok(())
    }

    /// Resolves a session token to a caller, or `None` if unknown, expired, disabled or expired account.
    pub fn caller_for_token(&self, token: &str, now: i64) -> Result<Option<Caller>, StoreError> {
        self.caller_for_hash(&auth::token_hash(token), now)
    }

    /// Like [`Store::caller_for_token`] for a stored session hash (playback tokens refer to it).
    pub fn caller_for_hash(&self, hash: &str, now: i64) -> Result<Option<Caller>, StoreError> {
        let row = self
            .conn()
            .query_row(
                &format!(
                    "SELECT {cols}, s.profile_id, p.is_child, p.max_age, s.device_id
                     FROM session s
                     JOIN account a ON a.id = s.account_id
                     LEFT JOIN profile p ON p.id = s.profile_id
                     WHERE s.token_hash = ?1 AND s.expires_at > ?2",
                    cols = ACCOUNT_COLUMNS
                        .split(", ")
                        .map(|c| format!("a.{c}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                params![hash, now],
                |row| {
                    Ok((
                        account_from_row(row)?,
                        row.get::<_, Option<i64>>(8)?,
                        row.get::<_, Option<i64>>(9)?.unwrap_or(0) != 0,
                        row.get::<_, Option<u8>>(10)?,
                        row.get::<_, Option<i64>>(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((account_row, profile, is_child, max_age, device)) = row else {
            return Ok(None);
        };
        let Some(account) = finish(Some(account_row))? else {
            return Ok(None);
        };
        if !account.usable_at(now) {
            return Ok(None);
        }
        let effective = symmedia_domain::permissions::effective(
            &account.permissions,
            &ProfileRestriction { is_child, max_age },
            &self.server_policy()?,
        );
        Ok(Some(Caller {
            account,
            profile,
            effective,
            agent_key: None,
            device,
            is_child,
        }))
    }

    pub fn server_policy(&self) -> Result<ServerPolicy, StoreError> {
        let remote: Option<String> = self
            .conn()
            .query_row(
                "SELECT value FROM server_setting WHERE key = 'remote_access_enabled'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(ServerPolicy {
            remote_access_enabled: remote.as_deref() == Some("true"),
        })
    }
}

/// Account as shown to administrators (no secrets, no viewing history, D48).
#[derive(Clone, Debug, Serialize)]
pub struct AccountSummary {
    pub id: i64,
    pub name: String,
    pub kind: AccountKind,
    pub status: String,
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub totp_enabled: bool,
    pub history_visible_to_admin: bool,
    pub permissions: PermissionSet,
}

impl Store {
    pub fn account_by_id(&self, id: i64) -> Result<Option<Account>, StoreError> {
        let row = self
            .conn()
            .query_row(
                &format!("SELECT {ACCOUNT_COLUMNS} FROM account WHERE id = ?1"),
                [id],
                account_from_row,
            )
            .optional()?;
        finish(row)
    }

    pub fn list_accounts(&self) -> Result<Vec<AccountSummary>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, name, kind, status, expires_at, created_at, permissions,
                    EXISTS (SELECT 1 FROM secret WHERE secret.name = 'totp:' || account.id),
                    history_visible_to_admin
             FROM account ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                AccountSummary {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    kind: AccountKind::parse(&row.get::<_, String>(2)?),
                    status: row.get(3)?,
                    expires_at: row.get(4)?,
                    created_at: row.get(5)?,
                    totp_enabled: row.get(7)?,
                    history_visible_to_admin: row.get::<_, i64>(8)? != 0,
                    permissions: PermissionSet::default(),
                },
                row.get::<_, String>(6)?,
            ))
        })?;
        rows.map(|row| {
            let (mut summary, json) = row?;
            summary.permissions = serde_json::from_str(&json)?;
            Ok(summary)
        })
        .collect()
    }

    pub fn update_account(
        &self,
        id: i64,
        permissions: &PermissionSet,
        expires_at: Option<i64>,
    ) -> Result<(), StoreError> {
        // What plays from outside was chosen for the old limit; the next start fits the new one.
        self.conn().execute(
            "UPDATE play_session SET ended_at = ?3
             WHERE account_id = ?1 AND remote = 1 AND ended_at IS NULL
               AND ?2 < COALESCE((SELECT json_extract(permissions, '$.bitrate_remote_max_kbps')
                                  FROM account WHERE id = ?1), 1 << 40)",
            params![id, permissions.bitrate_remote_max_kbps, crate::auth::now()],
        )?;
        self.conn().execute(
            "UPDATE account SET permissions = ?2, expires_at = ?3 WHERE id = ?1",
            params![id, serde_json::to_string(permissions)?, expires_at],
        )?;
        Ok(())
    }

    /// Disabling also ends every session at once (R53).
    pub fn set_account_active(&self, id: i64, active: bool) -> Result<(), StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "UPDATE account SET status = ?2 WHERE id = ?1",
            params![id, if active { "active" } else { "disabled" }],
        )?;
        if !active {
            tx.execute("DELETE FROM session WHERE account_id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Profiles and sessions go with the account (cascade); invitations keep the row without the link.
    pub fn delete_account(&self, id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM account WHERE id = ?1 AND kind <> 'owner'",
            [id],
        )?;
        Ok(())
    }
}

/// Second-factor state of an account; secrets hex-encoded (see migration 0004).
#[derive(Clone, Debug, Default)]
pub struct TotpState {
    pub secret: Option<Vec<u8>>,
    pub pending: Option<Vec<u8>>,
    pub last_step: Option<i64>,
}

impl Store {
    /// TOTP secrets live in the encrypted secret store (ADR 0009); this reads both slots.
    pub fn totp_state(&self, account_id: i64) -> Result<TotpState, StoreError> {
        let last_step: Option<i64> = self.conn().query_row(
            "SELECT totp_last_step FROM account WHERE id = ?1",
            [account_id],
            |row| row.get(0),
        )?;
        Ok(TotpState {
            secret: self.get_secret(&format!("totp:{account_id}"))?,
            pending: self.get_secret(&format!("totp_pending:{account_id}"))?,
            last_step,
        })
    }

    /// Whether the account has an active second factor, without decrypting it.
    pub fn totp_enabled(&self, account_id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM secret WHERE name = ?1",
                [format!("totp:{account_id}")],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn set_totp_pending(&self, account_id: i64, secret: &[u8]) -> Result<(), StoreError> {
        self.put_secret(&format!("totp_pending:{account_id}"), secret)
    }

    /// Activates the pending secret; `step` is the confirming code's step (no replay afterwards).
    pub fn activate_totp(&self, account_id: i64, step: i64) -> Result<(), StoreError> {
        let pending = self
            .get_secret(&format!("totp_pending:{account_id}"))?
            .ok_or(StoreError::SecretUnavailable)?;
        self.put_secret(&format!("totp:{account_id}"), &pending)?;
        self.delete_secret(&format!("totp_pending:{account_id}"))?;
        self.conn().execute(
            "UPDATE account SET totp_last_step = ?2 WHERE id = ?1",
            params![account_id, step],
        )?;
        Ok(())
    }

    /// Moves secrets stored as hex by earlier versions into the secret store (once, at open).
    pub(crate) fn move_plain_totp_secrets(&self) -> Result<(), StoreError> {
        let rows: Vec<(i64, Option<String>, Option<String>)> = {
            let mut stmt = self.conn().prepare(
                "SELECT id, totp_secret, totp_pending FROM account
                 WHERE totp_secret IS NOT NULL OR totp_pending IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        for (id, secret, pending) in rows {
            for (slot, value) in [("totp", secret), ("totp_pending", pending)] {
                if let Some(bytes) = value.and_then(|h| hex::decode(h).ok()) {
                    self.put_secret(&format!("{slot}:{id}"), &bytes)?;
                }
            }
            self.conn().execute(
                "UPDATE account SET totp_secret = NULL, totp_pending = NULL WHERE id = ?1",
                [id],
            )?;
        }
        Ok(())
    }

    pub fn set_totp_last_step(&self, account_id: i64, step: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE account SET totp_last_step = ?2 WHERE id = ?1",
            params![account_id, step],
        )?;
        Ok(())
    }

    pub fn clear_totp(&self, account_id: i64) -> Result<(), StoreError> {
        self.delete_secret(&format!("totp:{account_id}"))?;
        self.delete_secret(&format!("totp_pending:{account_id}"))?;
        self.conn().execute(
            "UPDATE account SET totp_last_step = NULL WHERE id = ?1",
            [account_id],
        )?;
        Ok(())
    }

    pub fn set_advanced_ui(&self, account_id: i64, advanced: bool) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE account SET advanced_ui = ?2 WHERE id = ?1",
            params![account_id, advanced],
        )?;
        Ok(())
    }

    pub fn set_history_visible(&self, account_id: i64, visible: bool) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE account SET history_visible_to_admin = ?2 WHERE id = ?1",
            params![account_id, visible],
        )?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT value FROM server_setting WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO server_setting (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Interface and metadata language (`en` until the setup wizard chooses, R46).
    /// Country whose age rating system applies (R14, R39); ISO 3166-1 alpha-2.
    pub fn country(&self) -> Result<String, StoreError> {
        Ok(self.setting("country")?.unwrap_or_else(|| "DE".into()))
    }

    pub fn language(&self) -> Result<String, StoreError> {
        Ok(self.setting("language")?.unwrap_or_else(|| "en".into()))
    }

    /// Address of this server from outside the home network (a reverse proxy or Tailscale);
    /// the apps switch to it when the home address does not answer.
    pub fn remote_url(&self) -> Result<Option<String>, StoreError> {
        Ok(self.setting("remote_url")?.filter(|u| !u.is_empty()))
    }

    pub fn set_remote_access(&self, enabled: bool) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO server_setting (key, value) VALUES ('remote_access_enabled', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [if enabled { "true" } else { "false" }],
        )?;
        Ok(())
    }

    /// Active accounts that would need a second factor with remote access on but have none (D50).
    pub fn accounts_missing_second_factor(&self) -> Result<Vec<String>, StoreError> {
        Ok(self
            .list_accounts()?
            .into_iter()
            .filter(|a| {
                a.status == "active"
                    && !a.totp_enabled
                    && a.permissions.requires_second_factor(true)
            })
            .map(|a| a.name)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use symmedia_domain::permissions::{Permission, Template};

    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn only_one_owner() {
        let (_dir, store) = store();
        let owner = Template::Owner.permission_set();
        assert!(!store.owner_exists().unwrap());
        store
            .create_account("Daniel", AccountKind::Owner, "h", &owner)
            .unwrap();
        assert!(store.owner_exists().unwrap());
        assert!(
            store
                .create_account("Zweiter", AccountKind::Owner, "h", &owner)
                .is_err()
        );
    }

    #[test]
    fn names_are_case_insensitive() {
        let (_dir, store) = store();
        let set = Template::WatchOnly.permission_set();
        store
            .create_account("Gast", AccountKind::Guest, "h", &set)
            .unwrap();
        assert!(store.account_by_name("gast").unwrap().is_some());
        assert!(
            store
                .create_account("GAST", AccountKind::Guest, "h", &set)
                .is_err()
        );
    }

    #[test]
    fn session_resolves_to_effective_rights_and_dies_with_disable() {
        let (_dir, store) = store();
        let id = store
            .create_account(
                "Gast",
                AccountKind::Guest,
                "h",
                &Template::WatchOnly.permission_set(),
            )
            .unwrap();
        store.create_session(id, "tok").unwrap();
        let caller = store.caller_for_token("tok", auth::now()).unwrap().unwrap();
        assert!(caller.effective.has(Permission::Play));
        // Remote access is off by default, so the remote right is not effective.
        assert!(!caller.effective.has(Permission::Remote));
        assert!(caller.profile.is_some());

        store
            .conn()
            .execute("UPDATE account SET status = 'disabled' WHERE id = ?1", [id])
            .unwrap();
        assert!(
            store
                .caller_for_token("tok", auth::now())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn expired_and_deleted_sessions_are_rejected() {
        let (_dir, store) = store();
        let id = store
            .create_account(
                "Gast",
                AccountKind::Guest,
                "h",
                &Template::WatchOnly.permission_set(),
            )
            .unwrap();
        store.create_session(id, "tok").unwrap();
        let later = auth::now() + SESSION_TTL_SECS + 1;
        assert!(store.caller_for_token("tok", later).unwrap().is_none());
        store.delete_session("tok").unwrap();
        assert!(
            store
                .caller_for_token("tok", auth::now())
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .caller_for_token("other", auth::now())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn tenth_failed_login_locks_temporarily() {
        let (_dir, store) = store();
        let id = store
            .create_account(
                "Gast",
                AccountKind::Guest,
                "h",
                &Template::WatchOnly.permission_set(),
            )
            .unwrap();
        for _ in 0..9 {
            store.record_login(id, false).unwrap();
        }
        assert!(!store.is_locked(id, auth::now()).unwrap());
        store.record_login(id, false).unwrap();
        assert!(store.is_locked(id, auth::now()).unwrap());
        assert!(!store.is_locked(id, auth::now() + LOCK_SECS + 1).unwrap());
        store.record_login(id, true).unwrap();
        assert!(!store.is_locked(id, auth::now()).unwrap());
    }

    #[test]
    fn owner_cannot_be_deleted() {
        let (_dir, store) = store();
        let id = store
            .create_account(
                "Daniel",
                AccountKind::Owner,
                "h",
                &Template::Owner.permission_set(),
            )
            .unwrap();
        store.delete_account(id).unwrap();
        assert!(store.account_by_id(id).unwrap().is_some());
    }
}
