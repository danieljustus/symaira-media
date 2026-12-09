//! Encrypted secret store (ADR 0009, R22). Values are sealed with XChaCha20-Poly1305 under a key
//! that never enters the database or a backup; the entry name is bound as associated data. A
//! missing or wrong key fails closed with `SecretUnavailable`, it never falls back to plaintext.

use std::io::Write;
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rusqlite::{OptionalExtension, params};

use crate::store::{Store, StoreError};

/// Default key file next to the database. Production setups may point elsewhere (ADR 0009).
pub const KEY_FILE: &str = "secret.key";
const KEY_VERSION: i64 = 1;

/// Where the 32-byte key comes from: a hex file (created with mode 600 if missing) or a hex value.
#[derive(Clone, Debug)]
pub enum KeySource {
    File(PathBuf),
    Hex(String),
}

impl KeySource {
    pub fn default_for(data_dir: &Path) -> Self {
        Self::File(data_dir.join(KEY_FILE))
    }
}

pub struct SecretKey(XChaCha20Poly1305);

fn parse_hex_key(hex_text: &str) -> Result<SecretKey, String> {
    let bytes = hex::decode(hex_text.trim()).map_err(|_| "secret key is not hex".to_owned())?;
    if bytes.len() != 32 {
        return Err("secret key must be 32 bytes (64 hex characters)".into());
    }
    XChaCha20Poly1305::new_from_slice(&bytes)
        .map(SecretKey)
        .map_err(|e| e.to_string())
}

impl SecretKey {
    pub fn load(source: &KeySource) -> Result<Self, String> {
        match source {
            KeySource::Hex(value) => parse_hex_key(value),
            KeySource::File(path) => match std::fs::read_to_string(path) {
                Ok(text) => parse_hex_key(&text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => create_key_file(path),
                Err(e) => Err(format!("cannot read secret key {}: {e}", path.display())),
            },
        }
    }

    fn seal(&self, name: &str, plaintext: &[u8]) -> Result<(Vec<u8>, Vec<u8>), StoreError> {
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(|_| StoreError::SecretUnavailable)?;
        let sealed = self
            .0
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: name.as_bytes(),
                },
            )
            .map_err(|_| StoreError::SecretUnavailable)?;
        Ok((nonce.to_vec(), sealed))
    }

    fn open(&self, name: &str, nonce: &[u8], sealed: &[u8]) -> Result<Vec<u8>, StoreError> {
        let nonce = XNonce::try_from(nonce).map_err(|_| StoreError::SecretUnavailable)?;
        self.0
            .decrypt(
                &nonce,
                Payload {
                    msg: sealed,
                    aad: name.as_bytes(),
                },
            )
            .map_err(|_| StoreError::SecretUnavailable)
    }
}

fn create_key_file(path: &Path) -> Result<SecretKey, String> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| e.to_string())?;
    let text = hex::encode(key);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .map_err(|e| format!("cannot create secret key {}: {e}", path.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("cannot write secret key {}: {e}", path.display()))?;
    parse_hex_key(&text)
}

impl Store {
    pub fn put_secret(&self, name: &str, plaintext: &[u8]) -> Result<(), StoreError> {
        let (nonce, sealed) = self.secret_key().seal(name, plaintext)?;
        self.conn().execute(
            "INSERT INTO secret (name, nonce, ciphertext, key_version, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (name) DO UPDATE SET nonce = excluded.nonce, ciphertext = excluded.ciphertext,
               key_version = excluded.key_version, updated_at = excluded.updated_at",
            params![name, nonce, sealed, KEY_VERSION, crate::auth::now()],
        )?;
        Ok(())
    }

    pub fn get_secret(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let row: Option<(Vec<u8>, Vec<u8>)> = self
            .conn()
            .query_row(
                "SELECT nonce, ciphertext FROM secret WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((nonce, sealed)) => self.secret_key().open(name, &nonce, &sealed).map(Some),
        }
    }

    pub fn delete_secret(&self, name: &str) -> Result<(), StoreError> {
        self.conn()
            .execute("DELETE FROM secret WHERE name = ?1", [name])?;
        Ok(())
    }

    /// Names only, for status output; values never leave the store (R22).
    pub fn secret_names(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self
            .conn()
            .prepare("SELECT name FROM secret ORDER BY name")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the loaded key opens the stored secrets; false means the key was lost or replaced.
    pub fn secrets_readable(&self) -> Result<bool, StoreError> {
        let Some(name) = self.secret_names()?.into_iter().next() else {
            return Ok(true);
        };
        match self.get_secret(&name) {
            Ok(_) => Ok(true),
            Err(StoreError::SecretUnavailable) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_values_round_trip_and_fail_closed_with_another_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.put_secret("totp:1", b"geheim").unwrap();
        assert_eq!(store.get_secret("totp:1").unwrap().unwrap(), b"geheim");
        let raw: Vec<u8> = store
            .conn()
            .query_row("SELECT ciphertext FROM secret", [], |r| r.get(0))
            .unwrap();
        assert!(
            !raw.windows(6).any(|w| w == b"geheim"),
            "stored in plain text"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(store);

        // Same key file: readable again. Another key: fails closed, no plaintext fallback.
        let store = Store::open(dir.path()).unwrap();
        assert!(store.secrets_readable().unwrap());
        drop(store);
        let other = KeySource::Hex("11".repeat(32));
        let store = Store::open_with_key(dir.path(), &other).unwrap();
        assert!(!store.secrets_readable().unwrap());
        assert!(matches!(
            store.get_secret("totp:1"),
            Err(StoreError::SecretUnavailable)
        ));
        // Entries are bound to their name: a copied ciphertext does not open under another name.
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO secret (name, nonce, ciphertext, key_version, updated_at)
                 SELECT 'totp:2', nonce, ciphertext, key_version, updated_at FROM secret WHERE name = 'totp:1'",
                [],
            )
            .unwrap();
        assert!(matches!(
            store.get_secret("totp:2"),
            Err(StoreError::SecretUnavailable)
        ));
    }

    #[test]
    fn plain_totp_secrets_from_earlier_versions_move_into_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO account (id, name, kind, password_hash, permissions, created_at, totp_secret)
                 VALUES (7, 'Alt', 'guest', 'x', '{\"rights\":[]}', 0, '0a0b0c');",
            )
            .unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store.totp_state(7).unwrap().secret.unwrap(),
            vec![10, 11, 12]
        );
        let left: Option<String> = store
            .conn()
            .query_row("SELECT totp_secret FROM account WHERE id = 7", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(left, None);
        assert!(store.totp_enabled(7).unwrap());
    }

    #[test]
    fn malformed_keys_are_rejected() {
        assert!(SecretKey::load(&KeySource::Hex("abc".into())).is_err());
        assert!(SecretKey::load(&KeySource::Hex("zz".repeat(32))).is_err());
    }
}
