-- Takeover from Audiobookshelf (Stufe 2 phase 7, R27): the server's address (the API token is in
-- the secret store as `abs_server:{id}:token`), what the last read found (libraries with their
-- folders and item counts as JSON), the ABS users with the profile each one maps to, and the
-- report of the last progress import. Read only towards ABS: nothing here is ever sent back.
CREATE TABLE abs_server (
    id             INTEGER PRIMARY KEY,
    name           TEXT NOT NULL UNIQUE COLLATE NOCASE,
    url            TEXT NOT NULL,
    libraries      TEXT NOT NULL DEFAULT '[]',
    read_at        INTEGER,
    imported_at    INTEGER,
    last_error     TEXT,
    last_report    TEXT,
    created_at     INTEGER NOT NULL
) STRICT;

CREATE TABLE abs_user (
    server_id  INTEGER NOT NULL REFERENCES abs_server (id) ON DELETE CASCADE,
    abs_id     TEXT NOT NULL,
    name       TEXT NOT NULL,
    profile_id INTEGER REFERENCES profile (id) ON DELETE SET NULL,
    PRIMARY KEY (server_id, abs_id)
) STRICT;
