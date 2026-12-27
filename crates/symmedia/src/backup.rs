//! Backup and restore (R25, 04a section 1). An archive is one SQLite file written with
//! `VACUUM INTO` (a consistent snapshot of the live database) plus a `backup_manifest` table
//! with the format version. Secrets stay encrypted inside; the key is never part of the
//! archive (ADR 0009). Media files are not part of a backup.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;

use crate::secrets::KeySource;
use crate::store::{DATABASE_FILE, Store, StoreError, known_migrations};

pub const FORMAT_VERSION: i64 = 1;
/// Held exclusively by `serve` and `restore`, so a restore never swaps a database in use.
pub const LOCK_FILE: &str = "symmedia.lock";
pub const BACKUP_DIR: &str = "backups";

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Query(#[from] rusqlite::Error),
    #[error("{0}")]
    Io(String),
    #[error("not a Symaira Media backup")]
    NotABackup,
    #[error("backup format {0} is newer than this server supports ({FORMAT_VERSION})")]
    NewerFormat(i64),
    #[error("backup contains migrations this server does not know: {0:?}")]
    NewerSchema(Vec<String>),
    #[error("the data directory is in use by a running server")]
    InUse,
    #[error(
        "the secret key does not open the secrets in this backup; restore the matching key file"
    )]
    KeyMismatch,
}

fn io(context: &str, path: &Path, e: std::io::Error) -> BackupError {
    BackupError::Io(format!("{context} {}: {e}", path.display()))
}

#[derive(Debug, Serialize)]
pub struct BackupInfo {
    pub format_version: i64,
    pub created_at: i64,
    pub app_version: String,
    pub migrations: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RestoreReport {
    pub backup: BackupInfo,
    /// Previous database moved aside, if there was one.
    pub previous: Option<PathBuf>,
    /// Indexed files that are no longer on disk. They stay in the index; the next scan
    /// reconciles them. Nothing is deleted.
    pub missing_files: usize,
    pub checked_files: usize,
}

/// Exclusive lock on the data directory, released on drop.
pub struct DataDirLock(#[allow(dead_code)] File);

pub fn lock_data_dir(data_dir: &Path) -> Result<DataDirLock, BackupError> {
    fs::create_dir_all(data_dir).map_err(|e| io("cannot create", data_dir, e))?;
    let path = data_dir.join(LOCK_FILE);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| io("cannot open lock", &path, e))?;
    match file.try_lock() {
        Ok(()) => Ok(DataDirLock(file)),
        Err(fs::TryLockError::WouldBlock) => Err(BackupError::InUse),
        Err(fs::TryLockError::Error(e)) => Err(io("cannot lock", &path, e)),
    }
}

/// Snapshot of `conn` into a new file at `out` (must not exist).
fn snapshot(conn: &Connection, out: &Path) -> Result<(), BackupError> {
    if out.exists() {
        return Err(BackupError::Io(format!("{} already exists", out.display())));
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| io("cannot create", parent, e))?;
    }
    let target = out
        .to_str()
        .ok_or_else(|| BackupError::Io("backup path is not UTF-8".into()))?;
    conn.execute("VACUUM INTO ?1", [target])?;
    Ok(())
}

pub(crate) fn timestamp_name(prefix: &str) -> String {
    format!("{prefix}-{}.db", crate::auth::now())
}

/// Writes the database behind `conn` as a backup archive to a new file at `out`.
pub(crate) fn write_archive(
    conn: &Connection,
    out: &Path,
    migrations: Vec<String>,
) -> Result<BackupInfo, BackupError> {
    snapshot(conn, out)?;
    let archive = Connection::open(out)?;
    let info = BackupInfo {
        format_version: FORMAT_VERSION,
        created_at: crate::auth::now(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        migrations,
    };
    archive.execute_batch(
        "CREATE TABLE backup_manifest (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;",
    )?;
    for (key, value) in [
        ("format_version", info.format_version.to_string()),
        ("created_at", info.created_at.to_string()),
        ("app_version", info.app_version.clone()),
    ] {
        archive.execute(
            "INSERT INTO backup_manifest (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
    }
    Ok(info)
}

impl Store {
    /// Writes a backup archive to `out` while the server keeps running.
    pub fn backup_to(&self, out: &Path) -> Result<BackupInfo, BackupError> {
        write_archive(self.conn(), out, self.applied_migrations()?)
    }
}

/// Reads and checks an archive without changing anything. A database a restore put aside has no
/// manifest, nor has what servers up to 0.12.0 saved before an update: archives all the same.
pub fn inspect(archive: &Path) -> Result<BackupInfo, BackupError> {
    let conn = Connection::open_with_flags(archive, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BackupError::NotABackup)?;
    let has_manifest: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'backup_manifest')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| BackupError::NotABackup)?;
    let get = |key: &str| -> Result<Option<String>, BackupError> {
        if !has_manifest {
            return Ok(None);
        }
        conn.query_row(
            "SELECT value FROM backup_manifest WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| BackupError::NotABackup)
    };
    let format_version: i64 = get("format_version")?
        .and_then(|v| v.parse().ok())
        .or((!has_manifest).then_some(FORMAT_VERSION))
        .ok_or(BackupError::NotABackup)?;
    if format_version > FORMAT_VERSION {
        return Err(BackupError::NewerFormat(format_version));
    }
    let migrations: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version")
            .map_err(|_| BackupError::NotABackup)?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    if migrations.is_empty() {
        return Err(BackupError::NotABackup);
    }
    let known = known_migrations();
    let unknown: Vec<String> = migrations
        .iter()
        .filter(|m| !known.contains(&m.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(BackupError::NewerSchema(unknown));
    }
    Ok(BackupInfo {
        format_version,
        created_at: get("created_at")?.and_then(|v| v.parse().ok()).unwrap_or(0),
        app_version: get("app_version")?.unwrap_or_default(),
        migrations,
    })
}

fn move_database(from_dir: &Path, base: &str, to: &Path) -> Result<(), BackupError> {
    for suffix in ["", "-wal", "-shm"] {
        let src = from_dir.join(format!("{base}{suffix}"));
        if src.exists() {
            let dst = PathBuf::from(format!("{}{suffix}", to.display()));
            fs::rename(&src, &dst).map_err(|e| io("cannot move", &src, e))?;
        }
    }
    Ok(())
}

/// Restores `archive` into `data_dir`. The server must be stopped. The previous database is
/// kept under `backups/`; if the key does not open the restored secrets, the previous
/// database is put back and nothing changes.
pub fn restore(
    archive: &Path,
    data_dir: &Path,
    key: &KeySource,
) -> Result<RestoreReport, BackupError> {
    let info = inspect(archive)?;
    fs::create_dir_all(data_dir).map_err(|e| io("cannot create", data_dir, e))?;
    let _lock = lock_data_dir(data_dir)?;

    let staging = data_dir.join(format!("{DATABASE_FILE}.restoring"));
    let _ = fs::remove_file(&staging);
    // Not a copy of the file: the last writes of a server that crashed are still in its WAL.
    let from = Connection::open_with_flags(archive, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    snapshot(&from, &staging)?;
    drop(from);
    Connection::open(&staging)?.execute_batch("DROP TABLE IF EXISTS backup_manifest;")?;

    let previous = if data_dir.join(DATABASE_FILE).exists() {
        let aside = data_dir
            .join(BACKUP_DIR)
            .join(timestamp_name("before-restore"));
        fs::create_dir_all(data_dir.join(BACKUP_DIR))
            .map_err(|e| io("cannot create", &data_dir.join(BACKUP_DIR), e))?;
        move_database(data_dir, DATABASE_FILE, &aside)?;
        Some(aside)
    } else {
        None
    };
    let live = data_dir.join(DATABASE_FILE);
    fs::rename(&staging, &live).map_err(|e| io("cannot move", &staging, e))?;

    let opened = Store::open_with_key(data_dir, key).map_err(BackupError::from);
    let checked = opened.and_then(|store| {
        if store.secrets_readable()? {
            Ok(store)
        } else {
            Err(BackupError::KeyMismatch)
        }
    });
    let store = match checked {
        Ok(store) => store,
        Err(e) => {
            // Undo: drop the restored database, bring the previous one back.
            for suffix in ["", "-wal", "-shm"] {
                let _ = fs::remove_file(data_dir.join(format!("{DATABASE_FILE}{suffix}")));
            }
            if let Some(aside) = &previous {
                for suffix in ["", "-wal", "-shm"] {
                    let src = PathBuf::from(format!("{}{suffix}", aside.display()));
                    if src.exists() {
                        let _ = fs::rename(&src, data_dir.join(format!("{DATABASE_FILE}{suffix}")));
                    }
                }
            }
            return Err(e);
        }
    };
    let (checked_files, missing_files) = store.count_missing_files()?;
    Ok(RestoreReport {
        backup: info,
        previous,
        missing_files,
        checked_files,
    })
}

impl Store {
    /// Compares the index against the disk: (files checked, files missing). Read only.
    pub fn count_missing_files(&self) -> Result<(usize, usize), StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT library.path, media_file.rel_path FROM media_file
             JOIN library ON library.id = media_file.library_id
             WHERE media_file.stream_download_id IS NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut checked = 0;
        let mut missing = 0;
        for row in rows {
            let (root, rel) = row?;
            checked += 1;
            if !Path::new(&root).join(rel).exists() {
                missing += 1;
            }
        }
        Ok((checked, missing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::AccountKind;
    use symmedia_domain::permissions::PermissionSet;

    fn seeded(dir: &Path, media: &Path) -> Store {
        let store = Store::open(dir).unwrap();
        let owner = store
            .create_account(
                "Daniel",
                AccountKind::Owner,
                "hash",
                &PermissionSet::default(),
            )
            .unwrap();
        std::fs::write(media.join("a.mkv"), b"x").unwrap();
        store
            .conn()
            .execute_batch(&format!(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 0);
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at) VALUES
                   (1, 1, 'a.mkv', 1, 0, 0), (2, 1, 'weg.mkv', 1, 0, 0);",
                media.display()
            ))
            .unwrap();
        let profile: i64 = store
            .conn()
            .query_row(
                "SELECT id FROM profile WHERE account_id = ?1",
                [owner],
                |r| r.get(0),
            )
            .unwrap();
        store.save_progress(profile, 1, 42.0, Some(100.0)).unwrap();
        store.set_totp_pending(owner, b"totp-secret").unwrap();
        store
    }

    #[test]
    fn restore_brings_back_accounts_library_progress_and_secrets() {
        let source = tempfile::tempdir().unwrap();
        let media = tempfile::tempdir().unwrap();
        let store = seeded(source.path(), media.path());
        let archive = source.path().join("backups/manual.db");
        let info = store.backup_to(&archive).unwrap();
        assert_eq!(info.format_version, FORMAT_VERSION);
        assert_eq!(inspect(&archive).unwrap().migrations, info.migrations);

        // Fresh data directory, same key (the key travels separately from the archive).
        let target = tempfile::tempdir().unwrap();
        let key = KeySource::File(source.path().join(crate::secrets::KEY_FILE));
        let report = restore(&archive, target.path(), &key).unwrap();
        assert_eq!((report.checked_files, report.missing_files), (2, 1));
        assert!(report.previous.is_none());

        let restored = Store::open_with_key(target.path(), &key).unwrap();
        let owner = restored.account_by_name("Daniel").unwrap().unwrap();
        assert_eq!(
            restored.totp_state(owner.id).unwrap().pending.unwrap(),
            b"totp-secret"
        );
        let position: f64 = restored
            .conn()
            .query_row("SELECT position FROM progress", [], |r| r.get(0))
            .unwrap();
        assert_eq!(position, 42.0);
        let manifest: Option<String> = restored
            .conn()
            .query_row(
                "SELECT name FROM sqlite_master WHERE name = 'backup_manifest'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(manifest, None);
        // The key file is not in the archive.
        assert!(!target.path().join(crate::secrets::KEY_FILE).exists());
    }

    /// The database a restore puts aside goes back in the same way, also the one of a server that
    /// crashed: its last writes are only in the WAL.
    #[test]
    fn a_restore_can_be_taken_back() {
        let (source, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let media = tempfile::tempdir().unwrap();
        let store = seeded(source.path(), media.path());
        let archive = crashed.path().join("b.db");
        store.backup_to(&archive).unwrap();
        store
            .create_account("Neu", AccountKind::Guest, "h", &PermissionSet::default())
            .unwrap();
        for suffix in ["", "-wal"] {
            let name = format!("{DATABASE_FILE}{suffix}");
            fs::copy(source.path().join(&name), crashed.path().join(&name)).unwrap();
        }
        let key = KeySource::File(source.path().join(crate::secrets::KEY_FILE));
        let there = || {
            let store = Store::open_with_key(crashed.path(), &key).unwrap();
            store.account_by_name("Neu").unwrap().is_some()
        };
        let aside = restore(&archive, crashed.path(), &key).unwrap().previous;
        assert!(!there(), "from before the account");
        restore(&aside.unwrap(), crashed.path(), &key).unwrap();
        assert!(there());
    }

    #[test]
    fn restore_with_the_wrong_key_changes_nothing() {
        let source = tempfile::tempdir().unwrap();
        let media = tempfile::tempdir().unwrap();
        let store = seeded(source.path(), media.path());
        let archive = source.path().join("b.db");
        store.backup_to(&archive).unwrap();

        let target = tempfile::tempdir().unwrap();
        let existing = Store::open(target.path()).unwrap();
        existing
            .create_account("Vorher", AccountKind::Owner, "h", &PermissionSet::default())
            .unwrap();
        drop(existing);

        let wrong = KeySource::default_for(target.path());
        assert!(matches!(
            restore(&archive, target.path(), &wrong),
            Err(BackupError::KeyMismatch)
        ));
        let after = Store::open(target.path()).unwrap();
        assert!(after.account_by_name("Vorher").unwrap().is_some());
        assert!(after.account_by_name("Daniel").unwrap().is_none());
    }

    #[test]
    fn restore_refuses_a_running_server_and_foreign_files() {
        let source = tempfile::tempdir().unwrap();
        let media = tempfile::tempdir().unwrap();
        let store = seeded(source.path(), media.path());
        let archive = source.path().join("b.db");
        store.backup_to(&archive).unwrap();

        let target = tempfile::tempdir().unwrap();
        // A fresh data directory is created by the lock (first `serve`).
        let _server = lock_data_dir(&target.path().join("new")).unwrap();
        let target_dir = target.path().join("new");
        let target = &target_dir;
        let key = KeySource::File(source.path().join(crate::secrets::KEY_FILE));
        assert!(matches!(
            restore(&archive, target, &key),
            Err(BackupError::InUse)
        ));

        let plain = source.path().join("plain.db");
        Connection::open(&plain)
            .unwrap()
            .execute_batch("CREATE TABLE t (x);")
            .unwrap();
        assert!(matches!(inspect(&plain), Err(BackupError::NotABackup)));
    }

    #[test]
    fn archives_from_a_newer_server_are_refused() {
        let source = tempfile::tempdir().unwrap();
        let store = Store::open(source.path()).unwrap();
        let archive = source.path().join("b.db");
        store.backup_to(&archive).unwrap();
        let conn = Connection::open(&archive).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version) VALUES ('9999_future')",
            [],
        )
        .unwrap();
        assert!(matches!(
            inspect(&archive),
            Err(BackupError::NewerSchema(_))
        ));
        conn.execute(
            "UPDATE backup_manifest SET value = '99' WHERE key = 'format_version'",
            [],
        )
        .unwrap();
        assert!(matches!(
            inspect(&archive),
            Err(BackupError::NewerFormat(99))
        ));
    }
}
