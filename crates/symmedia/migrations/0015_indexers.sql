-- Indexers (M2a phase 4; R02, R22). Newznab and Torznab with per-day query and grab limits
-- (Mediarium lacks the grab limit [I10]); a 429 or a limit answer pauses the indexer with a
-- reason and an end. The API key lives in the secret store (`indexer:<id>:api_key`), never
-- here; stored links carry `{apikey}` instead of the key.
CREATE TABLE indexer (
    id               INTEGER PRIMARY KEY,
    name             TEXT NOT NULL UNIQUE COLLATE NOCASE,
    protocol         TEXT NOT NULL CHECK (protocol IN ('newznab', 'torznab')),
    url              TEXT NOT NULL,
    api_path         TEXT NOT NULL DEFAULT '/api',
    enabled          INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    priority         INTEGER NOT NULL DEFAULT 25,
    movie_categories TEXT NOT NULL DEFAULT '[2000]',
    tv_categories    TEXT NOT NULL DEFAULT '[5000]',
    daily_limit      INTEGER CHECK (daily_limit IS NULL OR daily_limit > 0),
    grab_limit       INTEGER CHECK (grab_limit IS NULL OR grab_limit > 0),
    paused_until     INTEGER,
    pause_reason     TEXT,
    caps             TEXT,
    caps_at          INTEGER,
    last_error       TEXT,
    last_ok_at       INTEGER,
    created_at       INTEGER NOT NULL
) STRICT;

-- `day` is the UTC day number (unix time / 86400); limits reset at 00:00 UTC.
CREATE TABLE indexer_usage (
    indexer_id INTEGER NOT NULL REFERENCES indexer (id) ON DELETE CASCADE,
    day        INTEGER NOT NULL,
    queries    INTEGER NOT NULL DEFAULT 0,
    grabs      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (indexer_id, day)
) STRICT;

ALTER TABLE release_decision ADD COLUMN indexer_id INTEGER REFERENCES indexer (id) ON DELETE SET NULL;
ALTER TABLE release_decision ADD COLUMN protocol TEXT;
ALTER TABLE release_decision ADD COLUMN guid TEXT;
ALTER TABLE release_decision ADD COLUMN link TEXT;
ALTER TABLE release_decision ADD COLUMN season INTEGER;
ALTER TABLE release_decision ADD COLUMN episodes TEXT;
ALTER TABLE release_decision ADD COLUMN grabbed_at INTEGER;
