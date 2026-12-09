-- Catalog (phase 5): titles from open sources with the source of every field (ADR 0006).
CREATE TABLE title (
    id            INTEGER PRIMARY KEY,
    kind          TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    name          TEXT NOT NULL,
    original_name TEXT,
    year          INTEGER,
    wikidata_id   TEXT UNIQUE,
    tvmaze_id     INTEGER UNIQUE,
    imdb_id       TEXT,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE field_source (
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    field      TEXT NOT NULL,
    source     TEXT NOT NULL CHECK (source IN ('tvmaze', 'wikidata', 'tmdb', 'manual')),
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (title_id, field)
) STRICT;

CREATE TABLE episode (
    id        INTEGER PRIMARY KEY,
    title_id  INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    season    INTEGER NOT NULL,
    number    INTEGER NOT NULL,
    name      TEXT,
    airdate   TEXT,
    tvmaze_id INTEGER,
    UNIQUE (title_id, season, number)
) STRICT;

-- Match state per file: sure matches carry title (and episode), unsure ones keep the candidates
-- for review (R08). `match_checked_at` stops automatic re-matching; failures of the source leave it empty.
ALTER TABLE media_file ADD COLUMN title_id INTEGER REFERENCES title (id) ON DELETE SET NULL;
ALTER TABLE media_file ADD COLUMN episode_id INTEGER REFERENCES episode (id) ON DELETE SET NULL;
ALTER TABLE media_file ADD COLUMN match_reason TEXT;
ALTER TABLE media_file ADD COLUMN match_candidates TEXT NOT NULL DEFAULT '[]';
ALTER TABLE media_file ADD COLUMN match_checked_at INTEGER;

CREATE INDEX media_file_title ON media_file (title_id);
