//! SQLite store: one database per server, one writer (ADR 0001).

use std::io;

use crate::secrets::{KeySource, SecretKey};
use std::path::Path;

use rusqlite::OptionalExtension;
use symaira_core_sqlite::{Connection, Entry, MigrationSource};

/// Migrations are embedded so the binary needs no files beside it.
const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init.sql", include_str!("../migrations/0001_init.sql")),
    (
        "0002_accounts.sql",
        include_str!("../migrations/0002_accounts.sql"),
    ),
    (
        "0003_invitations.sql",
        include_str!("../migrations/0003_invitations.sql"),
    ),
    (
        "0004_profiles_totp.sql",
        include_str!("../migrations/0004_profiles_totp.sql"),
    ),
    (
        "0005_libraries.sql",
        include_str!("../migrations/0005_libraries.sql"),
    ),
    (
        "0006_catalog.sql",
        include_str!("../migrations/0006_catalog.sql"),
    ),
    (
        "0007_playback.sql",
        include_str!("../migrations/0007_playback.sql"),
    ),
    (
        "0008_search.sql",
        include_str!("../migrations/0008_search.sql"),
    ),
    (
        "0009_secrets.sql",
        include_str!("../migrations/0009_secrets.sql"),
    ),
    (
        "0010_agents_commands.sql",
        include_str!("../migrations/0010_agents_commands.sql"),
    ),
    (
        "0011_ratings.sql",
        include_str!("../migrations/0011_ratings.sql"),
    ),
    ("0012_jobs.sql", include_str!("../migrations/0012_jobs.sql")),
    (
        "0013_wanted.sql",
        include_str!("../migrations/0013_wanted.sql"),
    ),
    (
        "0014_acquisition_rules.sql",
        include_str!("../migrations/0014_acquisition_rules.sql"),
    ),
    (
        "0015_indexers.sql",
        include_str!("../migrations/0015_indexers.sql"),
    ),
    (
        "0016_downloads.sql",
        include_str!("../migrations/0016_downloads.sql"),
    ),
    (
        "0017_import_journal.sql",
        include_str!("../migrations/0017_import_journal.sql"),
    ),
    (
        "0018_retention.sql",
        include_str!("../migrations/0018_retention.sql"),
    ),
    (
        "0019_importer.sql",
        include_str!("../migrations/0019_importer.sql"),
    ),
    (
        "0020_engine_kinds.sql",
        include_str!("../migrations/0020_engine_kinds.sql"),
    ),
    (
        "0021_usenet_servers.sql",
        include_str!("../migrations/0021_usenet_servers.sql"),
    ),
    (
        "0022_usenet_jobs.sql",
        include_str!("../migrations/0022_usenet_jobs.sql"),
    ),
    (
        "0023_torrent_jobs.sql",
        include_str!("../migrations/0023_torrent_jobs.sql"),
    ),
    (
        "0024_devices.sql",
        include_str!("../migrations/0024_devices.sql"),
    ),
    (
        "0025_advanced_ui.sql",
        include_str!("../migrations/0025_advanced_ui.sql"),
    ),
    (
        "0026_history.sql",
        include_str!("../migrations/0026_history.sql"),
    ),
    (
        "0027_provider_history.sql",
        include_str!("../migrations/0027_provider_history.sql"),
    ),
    (
        "0028_books.sql",
        include_str!("../migrations/0028_books.sql"),
    ),
    (
        "0029_reading.sql",
        include_str!("../migrations/0029_reading.sql"),
    ),
    (
        "0030_book_wishes.sql",
        include_str!("../migrations/0030_book_wishes.sql"),
    ),
    (
        "0031_audiobookshelf.sql",
        include_str!("../migrations/0031_audiobookshelf.sql"),
    ),
    (
        "0032_device_requests.sql",
        include_str!("../migrations/0032_device_requests.sql"),
    ),
    (
        "0033_artwork.sql",
        include_str!("../migrations/0033_artwork.sql"),
    ),
    (
        "0034_episode_nfo_name.sql",
        include_str!("../migrations/0034_episode_nfo_name.sql"),
    ),
    (
        "0035_artwork_embedded.sql",
        include_str!("../migrations/0035_artwork_embedded.sql"),
    ),
    (
        "0036_title_facts.sql",
        include_str!("../migrations/0036_title_facts.sql"),
    ),
    (
        "0037_command_remove.sql",
        include_str!("../migrations/0037_command_remove.sql"),
    ),
    (
        "0038_wanted_command_repair.sql",
        include_str!("../migrations/0038_wanted_command_repair.sql"),
    ),
    (
        "0039_download_activity.sql",
        include_str!("../migrations/0039_download_activity.sql"),
    ),
    (
        "0040_wanted_scope.sql",
        include_str!("../migrations/0040_wanted_scope.sql"),
    ),
    (
        "0041_quality_replacement.sql",
        include_str!("../migrations/0041_quality_replacement.sql"),
    ),
    (
        "0042_usenet_job_identity.sql",
        include_str!("../migrations/0042_usenet_job_identity.sql"),
    ),
    (
        "0043_book_annotations.sql",
        include_str!("../migrations/0043_book_annotations.sql"),
    ),
    (
        "0044_eapi_sources.sql",
        include_str!("../migrations/0044_eapi_sources.sql"),
    ),
    (
        "0045_episode_score.sql",
        include_str!("../migrations/0045_episode_score.sql"),
    ),
    (
        "0046_half_stars.sql",
        include_str!("../migrations/0046_half_stars.sql"),
    ),
    (
        "0047_together_view.sql",
        include_str!("../migrations/0047_together_view.sql"),
    ),
    (
        "0048_watch_session.sql",
        include_str!("../migrations/0048_watch_session.sql"),
    ),
    (
        "0049_foreign_view.sql",
        include_str!("../migrations/0049_foreign_view.sql"),
    ),
    (
        "0050_wanted_original_language.sql",
        include_str!("../migrations/0050_wanted_original_language.sql"),
    ),
    (
        "0051_wanted_search.sql",
        include_str!("../migrations/0051_wanted_search.sql"),
    ),
    (
        "0052_indexer_language_override.sql",
        include_str!("../migrations/0052_indexer_language_override.sql"),
    ),
    (
        "0053_file_markers.sql",
        include_str!("../migrations/0053_file_markers.sql"),
    ),
    (
        "0054_streaming.sql",
        include_str!("../migrations/0054_streaming.sql"),
    ),
    (
        "0055_shared_views.sql",
        include_str!("../migrations/0055_shared_views.sql"),
    ),
    (
        "0056_service_status.sql",
        include_str!("../migrations/0056_service_status.sql"),
    ),
    (
        "0057_tmdb_trailer.sql",
        include_str!("../migrations/0057_tmdb_trailer.sql"),
    ),
    (
        "0058_watch_now.sql",
        include_str!("../migrations/0058_watch_now.sql"),
    ),
    (
        "0059_manual_book_wishes.sql",
        include_str!("../migrations/0059_manual_book_wishes.sql"),
    ),
    (
        "0060_media_file_added.sql",
        include_str!("../migrations/0060_media_file_added.sql"),
    ),
    (
        "0061_title_review.sql",
        include_str!("../migrations/0061_title_review.sql"),
    ),
    (
        "0062_quality_upgrades.sql",
        include_str!("../migrations/0062_quality_upgrades.sql"),
    ),
    (
        "0063_play_session_identity.sql",
        include_str!("../migrations/0063_play_session_identity.sql"),
    ),
    (
        "0064_play_sound.sql",
        include_str!("../migrations/0064_play_sound.sql"),
    ),
    (
        "0065_watch_wished.sql",
        include_str!("../migrations/0065_watch_wished.sql"),
    ),
    (
        "0066_indexer_streaming.sql",
        include_str!("../migrations/0066_indexer_streaming.sql"),
    ),
    (
        "0067_indexer_owner_only.sql",
        include_str!("../migrations/0067_indexer_owner_only.sql"),
    ),
];

pub const DATABASE_FILE: &str = "symmedia.db";

/// Migration versions this binary knows, in order.
pub fn known_migrations() -> Vec<&'static str> {
    MIGRATIONS
        .iter()
        .map(|(name, _)| name.trim_end_matches(".sql"))
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] symaira_core_sqlite::Error),
    #[error(transparent)]
    Query(#[from] rusqlite::Error),
    #[error("stored permission set is invalid: {0}")]
    Permissions(#[from] serde_json::Error),
    /// The secret key is missing or does not open the stored secrets (fails closed, ADR 0009).
    #[error("secret store unavailable")]
    SecretUnavailable,
    #[error("secret key: {0}")]
    Key(String),
    /// The database was written by a newer server; starting would risk it (04a section 1).
    #[error("database has migrations this server does not know: {0:?}; use a newer symmedia")]
    NewerSchema(Vec<String>),
    /// Every migration is preceded by a backup; without one the migration does not run.
    #[error("backup before migration failed: {0}")]
    PreMigrationBackup(String),
}

struct Embedded;

impl MigrationSource for Embedded {
    fn entries(&self) -> io::Result<Vec<Entry>> {
        Ok(MIGRATIONS
            .iter()
            .map(|(name, _)| Entry {
                name: (*name).to_owned(),
                is_dir: false,
            })
            .collect())
    }

    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        MIGRATIONS
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, sql)| sql.as_bytes().to_vec())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
    }
}

pub struct Store {
    conn: Connection,
    key: SecretKey,
}

impl Store {
    /// Opens (or creates) the database in `data_dir` with the key file next to it.
    pub fn open(data_dir: &Path) -> Result<Self, StoreError> {
        Self::open_with_key(data_dir, &KeySource::default_for(data_dir))
    }

    /// Opens the database, applies pending migrations and loads the secret key (ADR 0009).
    pub fn open_with_key(data_dir: &Path, key: &KeySource) -> Result<Self, StoreError> {
        let key = SecretKey::load(key).map_err(StoreError::Key)?;
        let mut conn = symaira_core_sqlite::open(data_dir.join(DATABASE_FILE))?;
        backup_before_migration(&conn, data_dir)?;
        symaira_core_sqlite::migrate(&mut conn, &Embedded)?;
        let store = Self { conn, key };
        store.move_plain_totp_secrets()?;
        Ok(store)
    }

    pub(crate) fn secret_key(&self) -> &SecretKey {
        &self.key
    }

    pub fn ping(&self) -> Result<(), StoreError> {
        self.conn.query_row("SELECT 1", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn applied_migrations(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }
}

/// Refuses databases from newer servers and snapshots existing databases before pending
/// migrations into `backups/` (04a section 1). A new, empty database needs no backup.
fn backup_before_migration(conn: &Connection, data_dir: &Path) -> Result<(), StoreError> {
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !has_table {
        return Ok(());
    }
    let applied: Vec<String> = {
        let mut stmt = conn.prepare("SELECT version FROM schema_migrations")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    let known = known_migrations();
    let unknown: Vec<String> = applied
        .iter()
        .filter(|v| !known.contains(&v.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(StoreError::NewerSchema(unknown));
    }
    let pending = known.iter().any(|v| !applied.iter().any(|a| a == v));
    if pending && !applied.is_empty() {
        let last = applied.iter().max().cloned().unwrap_or_default();
        let out = data_dir
            .join(crate::backup::BACKUP_DIR)
            .join(crate::backup::timestamp_name(&format!(
                "pre-migration-{last}"
            )));
        crate::backup::write_archive(conn, &out, applied)
            .map_err(|e| StoreError::PreMigrationBackup(e.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_migrations_are_preceded_by_a_backup_and_newer_databases_refused() {
        // A database written by the previous version: every migration but the last.
        struct AllButLast;
        impl MigrationSource for AllButLast {
            fn entries(&self) -> io::Result<Vec<Entry>> {
                let mut all = Embedded.entries()?;
                all.pop();
                Ok(all)
            }
            fn read(&self, name: &str) -> io::Result<Vec<u8>> {
                Embedded.read(name)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut conn = symaira_core_sqlite::open(dir.path().join(DATABASE_FILE)).unwrap();
        symaira_core_sqlite::migrate(&mut conn, &AllButLast).unwrap();
        drop(conn);
        let store = Store::open(dir.path()).unwrap();
        let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].starts_with("pre-migration-"), "{backups:?}");
        // The previous version takes it back with `symmedia restore`.
        let archive = dir.path().join("backups").join(&backups[0]);
        let manifest: i64 = rusqlite::Connection::open(&archive)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM backup_manifest", [], |r| r.get(0))
            .unwrap();
        assert_eq!(manifest, 3);
        let saved = crate::backup::inspect(&archive).unwrap();
        assert_eq!(saved.migrations.len(), known_migrations().len() - 1);
        // Opening again with nothing pending writes no further backup.
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_dir(dir.path().join("backups"))
                .unwrap()
                .count(),
            1
        );
        store
            .conn()
            .execute(
                "INSERT INTO schema_migrations (version) VALUES ('9999_future')",
                [],
            )
            .unwrap();
        drop(store);
        assert!(matches!(
            Store::open(dir.path()),
            Err(StoreError::NewerSchema(_))
        ));
    }

    /// Stufe 2: the CHECKs widen in place, nothing that refers to `title` or `library` is lost,
    /// other kinds stay refused and the search index gets the authors.
    #[test]
    fn books_migration_keeps_rows_and_widens_kinds() {
        struct Before;
        impl MigrationSource for Before {
            fn entries(&self) -> io::Result<Vec<Entry>> {
                let mut all = Embedded.entries()?;
                all.retain(|e| e.name.as_str() < "0028");
                Ok(all)
            }
            fn read(&self, name: &str) -> io::Result<Vec<u8>> {
                Embedded.read(name)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut conn = symaira_core_sqlite::open(dir.path().join(DATABASE_FILE)).unwrap();
        symaira_core_sqlite::migrate(&mut conn, &Before).unwrap();
        conn.execute_batch(
            "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '/m', 0);
             INSERT INTO title (id, kind, name, created_at, updated_at) VALUES (1, 'series', 'Dark', 0, 0);
             INSERT INTO episode (title_id, season, number) VALUES (1, 1, 1);
             INSERT INTO field_source (title_id, field, source, fetched_at) VALUES (1, 'name', 'tvmaze', 0);
             INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id)
                 VALUES (1, 'Dark/S01E01.mkv', 1, 0, 0, 1);",
        )
        .unwrap();
        drop(conn);
        let store = Store::open(dir.path()).unwrap();
        let conn = store.conn();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM episode"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM field_source"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM media_file WHERE title_id = 1"),
            1
        );
        conn.execute_batch(
            "INSERT INTO library (name, kind, path, created_at) VALUES ('B', 'book', '/b', 0);
             INSERT INTO library (name, kind, path, created_at) VALUES ('H', 'audiobook', '/h', 0);
             INSERT INTO title (id, kind, name, authors, created_at, updated_at)
                 VALUES (2, 'book', 'Die Verwandlung', '[\"Franz Kafka\"]', 0, 0);",
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO library (name, kind, path, created_at) VALUES ('X', 'music', '/x', 0)",
                []
            )
            .is_err()
        );
        assert!(
            conn.execute(
                "INSERT INTO title (kind, name, created_at, updated_at) VALUES ('audiobook', 'x', 0, 0)",
                []
            )
            .is_err()
        );
        assert_eq!(
            count("SELECT rowid FROM title_fts WHERE title_fts MATCH 'kafka'"),
            2
        );
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        // A fresh connection reads the edited schema too.
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert!(
            store
                .conn()
                .execute(
                    "INSERT INTO library (name, kind, path, created_at) VALUES ('B2', 'book', '/b2', 0)",
                    []
                )
                .is_ok()
        );
    }

    /// #47: books may be wished without a source id, films and series still may not; existing
    /// wishes stay, also for a connection that was open before the schema text changed.
    #[test]
    fn manual_book_wishes_migration_widens_the_check_for_books_only() {
        struct Before;
        impl MigrationSource for Before {
            fn entries(&self) -> io::Result<Vec<Entry>> {
                let mut all = Embedded.entries()?;
                all.retain(|e| e.name.as_str() < "0059");
                Ok(all)
            }
            fn read(&self, name: &str) -> io::Result<Vec<u8>> {
                Embedded.read(name)
            }
        }
        let insert = |conn: &rusqlite::Connection, kind: &str| {
            conn.execute(
                "INSERT INTO wanted (kind, name, created_at, updated_at) VALUES (?1, 'x', 0, 0)",
                [kind],
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        let mut conn = symaira_core_sqlite::open(&path).unwrap();
        symaira_core_sqlite::migrate(&mut conn, &Before).unwrap();
        conn.execute_batch(
            "INSERT INTO wanted (id, kind, wikidata_id, format, name, created_at, updated_at)
                 VALUES (1, 'book', 'Q1', 'ebook', 'Alt', 0, 0), (2, 'movie', 'Q2', NULL, 'Film', 0, 0);",
        )
        .unwrap();
        assert!(insert(&conn, "book").is_err());

        let store = Store::open(dir.path()).unwrap();
        for conn in [store.conn(), &conn] {
            assert!(insert(conn, "book").is_ok());
            assert!(insert(conn, "movie").is_err());
            assert!(insert(conn, "series").is_err());
        }
        let names: String = store
            .conn()
            .query_row(
                "SELECT group_concat(name) FROM wanted WHERE id < 3",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(names, "Alt,Film");
        let integrity: String = store
            .conn()
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
    }

    /// Rebuilding `command` (0037, 0052) keeps every wish's link to its request, and 0038 restores
    /// the links the first 0037 cleared; a wish imported without a request stays unlinked.
    #[test]
    fn command_rebuild_keeps_and_repairs_wish_links() {
        struct Upto(&'static str);
        impl MigrationSource for Upto {
            fn entries(&self) -> io::Result<Vec<Entry>> {
                let mut all = Embedded.entries()?;
                all.retain(|e| e.name.as_str() < self.0);
                Ok(all)
            }
            fn read(&self, name: &str) -> io::Result<Vec<u8>> {
                Embedded.read(name)
            }
        }
        const ROWS: &str = "INSERT INTO account (id, name, kind, password_hash, permissions, created_at)
                 VALUES (1, 'Daniel', 'owner', 'x', '{}', 0);
             INSERT INTO command (id, kind, payload, reason, state, account_id, created_at, decided_at)
                 VALUES (1, 'wanted', '{\"kind\":\"movie\",\"name\":\"Narnia\",\"wikidata_id\":\"Q485803\"}', '', 'executed', 1, 100, 100),
                        (2, 'wanted', '{\"kind\":\"series\",\"name\":\"The Last of Us\",\"tvmaze_id\":46562}', '', 'executed', 1, 200, 260);
             INSERT INTO wanted (id, kind, wikidata_id, tvmaze_id, name, account_id, command_id, created_at, updated_at)
                 VALUES (1, 'movie', 'Q1634740', NULL, 'Hugo', 1, NULL, 50, 50),
                        (2, 'movie', 'Q485803', NULL, 'Narnia', 1, 1, 100, 100),
                        (3, 'series', NULL, 46562, 'The Last of Us', 1, 2, 260, 260);";
        let links = |conn: &rusqlite::Connection| -> Vec<Option<i64>> {
            let mut stmt = conn
                .prepare("SELECT command_id FROM wanted ORDER BY id")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };

        // Before 0037: the fixed rebuild keeps the links.
        let dir = tempfile::tempdir().unwrap();
        let mut conn = symaira_core_sqlite::open(dir.path().join(DATABASE_FILE)).unwrap();
        symaira_core_sqlite::migrate(&mut conn, &Upto("0037")).unwrap();
        conn.execute_batch(ROWS).unwrap();
        symaira_core_sqlite::migrate(&mut conn, &Upto("0038")).unwrap();
        assert_eq!(links(&conn), [None, Some(1), Some(2)]);
        drop(conn);
        // The rebuild for the `grab` kind (0052) keeps them as well.
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(links(store.conn()), [None, Some(1), Some(2)]);
        drop(store);

        // After the first 0037 cleared them: 0038 finds each request again.
        let dir = tempfile::tempdir().unwrap();
        let mut conn = symaira_core_sqlite::open(dir.path().join(DATABASE_FILE)).unwrap();
        symaira_core_sqlite::migrate(&mut conn, &Upto("0038")).unwrap();
        conn.execute_batch(ROWS).unwrap();
        conn.execute_batch("UPDATE wanted SET command_id = NULL")
            .unwrap();
        drop(conn);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(links(store.conn()), [None, Some(1), Some(2)]);
    }

    fn all_versions() -> Vec<String> {
        MIGRATIONS
            .iter()
            .map(|(name, _)| name.trim_end_matches(".sql").to_owned())
            .collect()
    }

    #[test]
    fn open_applies_migrations_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.applied_migrations().unwrap(), all_versions());
        drop(store);

        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.applied_migrations().unwrap(), all_versions());
        store.ping().unwrap();
    }

    #[test]
    fn every_migration_file_is_embedded() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".sql"))
            .collect();
        on_disk.sort();
        let embedded: Vec<&str> = MIGRATIONS.iter().map(|(n, _)| *n).collect();
        assert_eq!(on_disk, embedded);
    }
}
