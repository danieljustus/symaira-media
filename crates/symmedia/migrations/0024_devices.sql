-- Paired app devices (M3 phase 2, R44). A device signs in with a long-lived session whose
-- row points here; removing the device ends that session.
CREATE TABLE device (
    id           INTEGER PRIMARY KEY,
    account_id   INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL CHECK (platform IN ('macos', 'ios', 'ipados', 'tvos')),
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL
) STRICT;

ALTER TABLE session ADD COLUMN device_id INTEGER REFERENCES device (id) ON DELETE CASCADE;

-- One-time pairing codes created in the web (5 minutes), stored only as hashes.
CREATE TABLE pairing_code (
    code_hash  TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
) STRICT;
