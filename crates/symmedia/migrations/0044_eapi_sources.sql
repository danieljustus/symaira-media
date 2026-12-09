-- Direct book sources (D93): the operator configures domain and account of a source that speaks
-- the EAPI; nothing is shipped and the feature stays off until a source is enabled. The
-- password lives in the secret store (`eapi:<id>:password`), never in this table, an answer or
-- a log. Quotas are the source's own numbers, cached from the last look.
CREATE TABLE eapi_source (
    id            INTEGER PRIMARY KEY,
    label         TEXT NOT NULL UNIQUE COLLATE NOCASE,
    domain        TEXT NOT NULL,
    username      TEXT NOT NULL,
    enabled       INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    paused_until  INTEGER,
    pause_reason  TEXT,
    quota_used    INTEGER,
    quota_limit   INTEGER,
    quota_at      INTEGER,
    last_error    TEXT,
    last_ok_at    INTEGER,
    created_at    INTEGER NOT NULL
) STRICT;

-- A book of a direct source carries its source and `id/hash` in `guid`; the file link is
-- resolved fresh at the grab, because links expire.
ALTER TABLE release_decision ADD COLUMN eapi_source_id INTEGER
    REFERENCES eapi_source (id) ON DELETE SET NULL;

-- Direct downloads go through the same row, import and history as usenet and torrent
-- (ADR 0010). SQLite cannot change a CHECK, so the table is rebuilt like in 0020.
CREATE TEMP TABLE keep_download_client AS SELECT id, client_id FROM download WHERE client_id IS NOT NULL;

CREATE TABLE download_new (
    id           INTEGER PRIMARY KEY,
    wanted_id    INTEGER REFERENCES wanted (id) ON DELETE SET NULL,
    decision_id  INTEGER REFERENCES release_decision (id) ON DELETE SET NULL,
    client_id    INTEGER REFERENCES download_client (id) ON DELETE SET NULL,
    client_ref   TEXT NOT NULL,
    name         TEXT NOT NULL,
    protocol     TEXT NOT NULL CHECK (protocol IN ('usenet', 'torrent', 'eapi')),
    state        TEXT NOT NULL DEFAULT 'queued'
                 CHECK (state IN ('queued', 'downloading', 'completed', 'failed', 'cancelled',
                                  'imported', 'rejected')),
    progress     REAL NOT NULL DEFAULT 0,
    size_bytes   INTEGER,
    remote_path  TEXT,
    local_path   TEXT,
    error        TEXT,
    seeding      INTEGER NOT NULL DEFAULT 0 CHECK (seeding IN (0, 1)),
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    finished_at  INTEGER,
    imported_path TEXT,
    eta_seconds  INTEGER,
    paused       INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1))
) STRICT;

INSERT INTO download_new (id, wanted_id, decision_id, client_id, client_ref, name, protocol, state,
    progress, size_bytes, remote_path, local_path, error, seeding, created_at, updated_at,
    finished_at, imported_path, eta_seconds, paused)
    SELECT id, wanted_id, decision_id, client_id, client_ref, name, protocol, state, progress,
           size_bytes, remote_path, local_path, error, seeding, created_at, updated_at,
           finished_at, imported_path, eta_seconds, paused FROM download;
DROP TABLE download;
ALTER TABLE download_new RENAME TO download;
CREATE INDEX download_state ON download (state, updated_at);
CREATE INDEX download_wanted ON download (wanted_id);

-- Dropping the old table would have cleared `client_id` (ON DELETE SET NULL); write it back.
UPDATE download SET client_id = (SELECT k.client_id FROM keep_download_client k WHERE k.id = download.id)
    WHERE id IN (SELECT id FROM keep_download_client);
DROP TABLE keep_download_client;
