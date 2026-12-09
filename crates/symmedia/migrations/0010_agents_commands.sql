-- Agent keys (R20, 02b): belong to an account, read and propose only, never approve.
-- Tokens are stored only as SHA-256 hashes.
CREATE TABLE agent_key (
    id           INTEGER PRIMARY KEY,
    account_id   INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    UNIQUE (account_id, name)
) STRICT;

-- Command core (ADR 0003): proposals with a reason, executed only after human approval.
CREATE TABLE command (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL CHECK (kind IN ('match')),
    payload      TEXT NOT NULL,
    reason       TEXT NOT NULL,
    state        TEXT NOT NULL DEFAULT 'proposed'
                 CHECK (state IN ('proposed', 'running', 'executed', 'rejected', 'failed')),
    account_id   INTEGER REFERENCES account (id) ON DELETE SET NULL,
    agent_key_id INTEGER REFERENCES agent_key (id) ON DELETE SET NULL,
    -- Kept for the record when the key is revoked later.
    agent_key_name TEXT,
    created_at   INTEGER NOT NULL,
    decided_by   INTEGER REFERENCES account (id) ON DELETE SET NULL,
    decided_at   INTEGER,
    result       TEXT
) STRICT;

CREATE INDEX command_state ON command (state, id);
