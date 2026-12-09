-- Removing a title from the disk (TestFlight feedback): a command of kind `remove` (ADR 0003).
-- SQLite cannot change a CHECK, so `command` is rebuilt with the new kind, as in 0013.
-- `wanted.command_id` refers to it with ON DELETE SET NULL, and dropping the old table would
-- clear that column: the values are kept aside and written back, as in 0020. (The first
-- version of this file lacked that; 0038 repairs databases it already ran on.)
CREATE TEMP TABLE keep_command_ref AS SELECT id, command_id FROM wanted WHERE command_id IS NOT NULL;

CREATE TABLE command_new (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL
                 CHECK (kind IN ('match', 'wanted', 'cleanup', 'retry', 'rule_change', 'remove')),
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
