-- Issue #100. An indexer that serves one language names it for releases without a language tag
-- (ISO 639-2/B), and a rejected release can be grabbed by hand: the decision records who
-- overrode which rules and when.
ALTER TABLE indexer ADD COLUMN default_language TEXT
    CHECK (default_language IS NULL OR default_language GLOB '[a-z][a-z][a-z]');
ALTER TABLE release_decision ADD COLUMN override_by INTEGER REFERENCES account (id) ON DELETE SET NULL;
ALTER TABLE release_decision ADD COLUMN override_rules TEXT;
ALTER TABLE release_decision ADD COLUMN override_at INTEGER;

-- Command kind `grab` (a rejected release grabbed anyway, ADR 0003). SQLite cannot change a
-- CHECK, so `command` is rebuilt as in 0037; `wanted.command_id` refers to it with ON DELETE SET
-- NULL, so those values are kept aside and written back.
CREATE TEMP TABLE keep_command_ref AS SELECT id, command_id FROM wanted WHERE command_id IS NOT NULL;

CREATE TABLE command_new (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL
                 CHECK (kind IN ('match', 'wanted', 'cleanup', 'retry', 'rule_change', 'remove', 'grab')),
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

UPDATE wanted SET command_id = (SELECT k.command_id FROM keep_command_ref k WHERE k.id = wanted.id)
    WHERE id IN (SELECT id FROM keep_command_ref);
DROP TABLE keep_command_ref;
