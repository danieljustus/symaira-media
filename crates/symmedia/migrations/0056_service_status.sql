-- The last real answer of each outside source the server asks for metadata and pictures (D103):
-- `ok`, `rejected` (401 or 403: the key is refused) or `unreachable`. `since` is when the
-- source entered this state, `checked_at` the last answer. A refused key stays visible after a
-- restart, when no new lookup has asked yet.
CREATE TABLE service_status (
    service TEXT PRIMARY KEY,
    health TEXT NOT NULL CHECK (health IN ('ok', 'rejected', 'unreachable')),
    http_status INTEGER,
    since INTEGER NOT NULL,
    checked_at INTEGER NOT NULL
);
