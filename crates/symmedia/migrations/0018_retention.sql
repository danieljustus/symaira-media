-- Cleanup (M2a phase 7; R23, R38, ADR 0004). Rules pick watched movies; foreign history from
-- Plex, Jellyfin and Emby counts as watched and must be complete and fresh before anything moves.

-- Tag "behalten": never cleaned up.
ALTER TABLE title ADD COLUMN keep INTEGER NOT NULL DEFAULT 0 CHECK (keep IN (0, 1));

-- NULL library: every movie library. `automatic` runs without a proposal (hourly job).
CREATE TABLE retention_rule (
    id           INTEGER PRIMARY KEY,
    name         TEXT NOT NULL UNIQUE COLLATE NOCASE,
    library_id   INTEGER REFERENCES library (id) ON DELETE CASCADE,
    watched_days INTEGER NOT NULL DEFAULT 1 CHECK (watched_days BETWEEN 0 AND 3650),
    max_per_run  INTEGER NOT NULL DEFAULT 50 CHECK (max_per_run BETWEEN 1 AND 1000),
    fresh_hours  INTEGER NOT NULL DEFAULT 48 CHECK (fresh_hours BETWEEN 1 AND 720),
    automatic    INTEGER NOT NULL DEFAULT 0 CHECK (automatic IN (0, 1)),
    enabled      INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_run_at  INTEGER,
    last_result  TEXT,
    created_at   INTEGER NOT NULL
) STRICT;

-- Read-only history sources; the token lives in the secret store as `foreign_server:<id>:secret`.
CREATE TABLE foreign_server (
    id               INTEGER PRIMARY KEY,
    name             TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind             TEXT NOT NULL CHECK (kind IN ('plex', 'jellyfin', 'emby')),
    url              TEXT NOT NULL,
    enabled          INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_complete_at INTEGER,
    last_attempt_at  INTEGER,
    last_error       TEXT,
    items            INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL
) STRICT;

-- Watched movies as the last complete fetch saw them, per user of the source.
CREATE TABLE foreign_watched (
    server_id  INTEGER NOT NULL REFERENCES foreign_server (id) ON DELETE CASCADE,
    imdb_id    TEXT NOT NULL,
    user_name  TEXT NOT NULL,
    watched_at INTEGER NOT NULL,
    PRIMARY KEY (server_id, imdb_id, user_name)
) STRICT;

CREATE INDEX foreign_watched_imdb ON foreign_watched (imdb_id);
