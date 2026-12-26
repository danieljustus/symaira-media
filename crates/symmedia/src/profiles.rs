//! Profiles below an account (ADR 0011): only restrict, never widen.

use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::auth;
use crate::store::{Store, StoreError};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Profile {
    pub id: i64,
    pub name: String,
    pub is_child: bool,
    pub max_age: Option<u8>,
    pub has_pin: bool,
    /// Preferred audio languages, ISO 639-2 (R12).
    pub languages: Vec<String>,
    /// The other accounts of this server see what this profile saw and rated (#1, D101).
    pub share_views: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProfileError {
    NameTaken,
    LastProfile,
    NotFound,
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Profile, Option<String>)> {
    let pin: Option<String> = row.get(4)?;
    Ok((
        Profile {
            id: row.get(0)?,
            name: row.get(1)?,
            is_child: row.get::<_, i64>(2)? != 0,
            max_age: row.get(3)?,
            has_pin: pin.is_some(),
            languages: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
            share_views: row.get::<_, i64>(6)? != 0,
        },
        pin,
    ))
}

impl Store {
    pub fn list_profiles(&self, account_id: i64) -> Result<Vec<Profile>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, name, is_child, max_age, pin_hash, languages, share_views FROM profile WHERE account_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([account_id], from_row)?;
        Ok(rows.map(|r| r.map(|(p, _)| p)).collect::<Result<_, _>>()?)
    }

    /// The profile with its PIN hash, only if it belongs to `account_id`.
    pub fn profile(
        &self,
        account_id: i64,
        profile_id: i64,
    ) -> Result<Option<(Profile, Option<String>)>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, name, is_child, max_age, pin_hash, languages, share_views FROM profile WHERE account_id = ?1 AND id = ?2",
                params![account_id, profile_id],
                from_row,
            )
            .optional()?)
    }

    pub fn create_profile(
        &self,
        account_id: i64,
        name: &str,
        is_child: bool,
        max_age: Option<u8>,
        pin_hash: Option<&str>,
    ) -> Result<Result<i64, ProfileError>, StoreError> {
        match self.conn().execute(
            "INSERT INTO profile (account_id, name, is_child, max_age, pin_hash) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account_id, name, is_child, max_age, pin_hash],
        ) {
            Ok(_) => Ok(Ok(self.conn().last_insert_rowid())),
            Err(e) if crate::invitations::is_unique_violation(&e) => Ok(Err(ProfileError::NameTaken)),
            Err(e) => Err(e.into()),
        }
    }

    pub fn set_profile_languages(
        &self,
        account_id: i64,
        profile_id: i64,
        languages: &[String],
    ) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "UPDATE profile SET languages = ?3 WHERE account_id = ?1 AND id = ?2",
            params![account_id, profile_id, serde_json::to_string(languages)?],
        )? == 1)
    }

    /// Whether the profile shows its views and ratings to the other accounts (#1, D101).
    pub fn set_share_views(
        &self,
        account_id: i64,
        profile_id: i64,
        share: bool,
    ) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "UPDATE profile SET share_views = ?3 WHERE account_id = ?1 AND id = ?2",
            params![account_id, profile_id, share],
        )? == 1)
    }

    pub fn delete_profile(
        &self,
        account_id: i64,
        profile_id: i64,
    ) -> Result<Result<(), ProfileError>, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM profile WHERE account_id = ?1",
            [account_id],
            |row| row.get(0),
        )?;
        let exists = tx
            .query_row(
                "SELECT 1 FROM profile WHERE account_id = ?1 AND id = ?2",
                params![account_id, profile_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Ok(Err(ProfileError::NotFound));
        }
        if count <= 1 {
            return Ok(Err(ProfileError::LastProfile));
        }
        // A session without a profile has the rights of the whole account, so whoever is signed
        // in on a restricted profile is signed out with it, the device included.
        const RESTRICTED: &str = "SELECT id FROM profile
            WHERE id = ?1 AND (is_child = 1 OR max_age IS NOT NULL)";
        for sql in [
            format!(
                "DELETE FROM device WHERE id IN (SELECT device_id FROM session WHERE profile_id IN ({RESTRICTED}))"
            ),
            format!("DELETE FROM session WHERE profile_id IN ({RESTRICTED})"),
        ] {
            tx.execute(&sql, [profile_id])?;
        }
        tx.execute("DELETE FROM profile WHERE id = ?1", [profile_id])?;
        tx.commit()?;
        Ok(Ok(()))
    }

    pub fn set_session_profile(&self, token: &str, profile_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE session SET profile_id = ?2 WHERE token_hash = ?1",
            params![auth::token_hash(token), profile_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use symmedia_domain::permissions::Template;

    use super::*;
    use crate::accounts::AccountKind;

    #[test]
    fn profiles_are_scoped_to_their_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let set = Template::Family.permission_set();
        let a = store
            .create_account("Daniel", AccountKind::Owner, "h", &set)
            .unwrap();
        let b = store
            .create_account("Gast", AccountKind::Guest, "h", &set)
            .unwrap();
        let kid = store
            .create_profile(a, "Ada", true, Some(6), Some("pin"))
            .unwrap()
            .unwrap();
        assert!(
            store
                .create_profile(a, "Lio", true, Some(0), None)
                .unwrap()
                .is_ok()
        );
        assert!(store.profile(b, kid).unwrap().is_none());
        let (profile, pin) = store.profile(a, kid).unwrap().unwrap();
        assert!(profile.is_child && profile.has_pin && pin.is_some());
        assert_eq!(
            store.create_profile(a, "Ada", false, None, None).unwrap(),
            Err(ProfileError::NameTaken)
        );
        assert_eq!(
            store.delete_profile(b, kid).unwrap(),
            Err(ProfileError::NotFound)
        );
        let only_b = store.list_profiles(b).unwrap()[0].id;
        assert_eq!(
            store.delete_profile(b, only_b).unwrap(),
            Err(ProfileError::LastProfile)
        );
        assert_eq!(store.delete_profile(a, kid).unwrap(), Ok(()));
    }
}
