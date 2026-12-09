-- Invitations (R49): single use, expiring, revocable. Tokens only as SHA-256.
CREATE TABLE invitation (
    id          INTEGER PRIMARY KEY,
    token_hash  TEXT NOT NULL UNIQUE,
    kind        TEXT NOT NULL CHECK (kind IN ('household', 'guest')),
    permissions TEXT NOT NULL,
    note        TEXT,
    created_by  INTEGER REFERENCES account (id) ON DELETE SET NULL,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    accepted_by INTEGER REFERENCES account (id) ON DELETE SET NULL,
    accepted_at INTEGER,
    revoked_at  INTEGER
) STRICT;

-- Temporary lock after repeated failed logins.
ALTER TABLE account ADD COLUMN locked_until INTEGER;
