-- Accounts with permission sets (ADR 0011). The permission set is stored as JSON
-- (symmedia_domain::permissions::PermissionSet); it is always read and written whole.
CREATE TABLE account (
    id                       INTEGER PRIMARY KEY,
    name                     TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind                     TEXT NOT NULL CHECK (kind IN ('owner', 'household', 'guest')),
    password_hash            TEXT NOT NULL,
    status                   TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'disabled')),
    expires_at               INTEGER,
    failed_logins            INTEGER NOT NULL DEFAULT 0,
    history_visible_to_admin INTEGER NOT NULL DEFAULT 0,
    permissions              TEXT NOT NULL,
    created_at               INTEGER NOT NULL
) STRICT;

-- Exactly one owner (02b Abschnitt 2).
CREATE UNIQUE INDEX account_single_owner ON account (kind) WHERE kind = 'owner';

CREATE TABLE profile (
    id         INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    is_child   INTEGER NOT NULL DEFAULT 0,
    max_age    INTEGER,
    pin_hash   TEXT,
    UNIQUE (account_id, name)
) STRICT;

-- Session tokens are stored only as SHA-256 hashes.
CREATE TABLE session (
    token_hash TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    profile_id INTEGER REFERENCES profile (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;
