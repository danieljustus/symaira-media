-- News servers of the built-in Usenet engine (M2b phase 1, R03). The password lives in the
-- secret store as `usenet_server:<id>:secret`. Lower `priority` is asked first; a server with a
-- higher value is a backup for articles the others do not have (430).
CREATE TABLE usenet_server (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    host        TEXT NOT NULL,
    port        INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    tls         INTEGER NOT NULL DEFAULT 1 CHECK (tls IN (0, 1)),
    username    TEXT,
    connections INTEGER NOT NULL DEFAULT 8 CHECK (connections BETWEEN 1 AND 100),
    priority    INTEGER NOT NULL DEFAULT 0 CHECK (priority BETWEEN 0 AND 99),
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_error  TEXT,
    last_ok_at  INTEGER,
    created_at  INTEGER NOT NULL
) STRICT;
