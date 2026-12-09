-- Server-wide key/value settings (setup state, server identity).
CREATE TABLE server_setting (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
