-- Wishes (M2a phase 2, R01, R52). A wish is a command of kind `wanted` (ADR 0003): proposed
-- by a member, executed on approval or at once with the auto right. Executing it creates the
-- `wanted` row that acquisition monitors. SQLite cannot change a CHECK, so `command` is rebuilt
-- with the kinds of M2a.
CREATE TABLE command_new (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL
                 CHECK (kind IN ('match', 'wanted', 'cleanup', 'retry', 'rule_change')),
    payload      TEXT NOT NULL,
    reason       TEXT NOT NULL,
    state        TEXT NOT NULL DEFAULT 'proposed'
                 CHECK (state IN ('proposed', 'running', 'executed', 'rejected', 'failed')),
    account_id   INTEGER REFERENCES account (id) ON DELETE SET NULL,
    agent_key_id INTEGER REFERENCES agent_key (id) ON DELETE SET NULL,
    agent_key_name TEXT,
    created_at   INTEGER NOT NULL,
    decided_by   INTEGER REFERENCES account (id) ON DELETE SET NULL,
    decided_at   INTEGER,
    result       TEXT
) STRICT;
INSERT INTO command_new SELECT id, kind, payload, reason, state, account_id, agent_key_id,
    agent_key_name, created_at, decided_by, decided_at, result FROM command;
DROP TABLE command;
ALTER TABLE command_new RENAME TO command;
CREATE INDEX command_state ON command (state, id);
CREATE INDEX command_kind_account ON command (kind, account_id, created_at);

-- What acquisition watches for. The account stays for quotas and "my wishes"; it becomes NULL
-- when the account is deleted (R54: wishes without personal reference).
CREATE TABLE wanted (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    wikidata_id TEXT,
    tvmaze_id   INTEGER,
    imdb_id     TEXT,
    name        TEXT NOT NULL,
    year        INTEGER,
    state       TEXT NOT NULL DEFAULT 'monitored'
                CHECK (state IN ('monitored', 'downloading', 'available', 'cancelled')),
    account_id  INTEGER REFERENCES account (id) ON DELETE SET NULL,
    command_id  INTEGER REFERENCES command (id) ON DELETE SET NULL,
    title_id    INTEGER REFERENCES title (id) ON DELETE SET NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    CHECK (wikidata_id IS NOT NULL OR tvmaze_id IS NOT NULL)
) STRICT;

CREATE UNIQUE INDEX wanted_open_wikidata ON wanted (wikidata_id)
    WHERE wikidata_id IS NOT NULL AND state <> 'cancelled';
CREATE UNIQUE INDEX wanted_open_tvmaze ON wanted (tvmaze_id)
    WHERE tvmaze_id IS NOT NULL AND state <> 'cancelled';
