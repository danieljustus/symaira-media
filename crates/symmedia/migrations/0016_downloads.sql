-- Download ways (M2a phase 5; R41, ADR 0010). External clients behind one interface; the secret
-- (API key or password) lives in the secret store as `download_client:<id>:secret`. `path_map`
-- translates paths the client reports (inside its container) to paths this server sees.
CREATE TABLE download_client (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind        TEXT NOT NULL CHECK (kind IN ('sabnzbd', 'nzbget', 'qbittorrent')),
    url         TEXT NOT NULL,
    username    TEXT,
    category    TEXT NOT NULL DEFAULT 'symmedia',
    path_map    TEXT NOT NULL DEFAULT '[]',
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    priority    INTEGER NOT NULL DEFAULT 25,
    last_error  TEXT,
    last_ok_at  INTEGER,
    created_at  INTEGER NOT NULL
) STRICT;

-- One handover to a client. `client_ref` is the client's id (SABnzbd nzo_id, NZBGet NZBID,
-- torrent info hash). Paths: `remote_path` as the client reports it, `local_path` mapped.
CREATE TABLE download (
    id           INTEGER PRIMARY KEY,
    wanted_id    INTEGER REFERENCES wanted (id) ON DELETE SET NULL,
    decision_id  INTEGER REFERENCES release_decision (id) ON DELETE SET NULL,
    client_id    INTEGER REFERENCES download_client (id) ON DELETE SET NULL,
    client_ref   TEXT NOT NULL,
    name         TEXT NOT NULL,
    protocol     TEXT NOT NULL CHECK (protocol IN ('usenet', 'torrent')),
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
    finished_at  INTEGER
) STRICT;

CREATE INDEX download_state ON download (state, updated_at);
CREATE INDEX download_wanted ON download (wanted_id);
