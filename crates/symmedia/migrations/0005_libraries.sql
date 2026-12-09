-- Libraries and the file inventory (phase 4). The inventory is an index of files on disk;
-- removing rows never touches media files.
CREATE TABLE library (
    id                  INTEGER PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind                TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    path                TEXT NOT NULL UNIQUE,
    required_languages  TEXT NOT NULL DEFAULT '[]',
    preferred_languages TEXT NOT NULL DEFAULT '[]',
    created_at          INTEGER NOT NULL,
    last_scan_at        INTEGER
) STRICT;

CREATE TABLE media_file (
    id          INTEGER PRIMARY KEY,
    library_id  INTEGER NOT NULL REFERENCES library (id) ON DELETE CASCADE,
    rel_path    TEXT NOT NULL,
    size        INTEGER NOT NULL,
    mtime       INTEGER NOT NULL,
    container   TEXT,
    duration    REAL,
    streams     TEXT NOT NULL DEFAULT '[]',
    probe_error TEXT,
    match_state TEXT NOT NULL DEFAULT 'unmatched' CHECK (match_state IN ('unmatched', 'matched')),
    scanned_at  INTEGER NOT NULL,
    UNIQUE (library_id, rel_path)
) STRICT;
