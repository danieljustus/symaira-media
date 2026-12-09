-- Built-in engines (M2b phase 1; ADR 0010, D73): `usenet` and `torrent` join the external
-- clients as download ways. Their settings (download folder, limits, interface) live in
-- `options` as JSON. SQLite cannot change a CHECK, so the table is rebuilt. `download.client_id`
-- refers to it with ON DELETE SET NULL, and dropping the old table would clear that column:
-- the values are kept aside and written back.
CREATE TEMP TABLE keep_client_ref AS SELECT id, client_id FROM download WHERE client_id IS NOT NULL;

CREATE TABLE download_client_new (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind        TEXT NOT NULL
                CHECK (kind IN ('sabnzbd', 'nzbget', 'qbittorrent', 'usenet', 'torrent')),
    url         TEXT NOT NULL,
    username    TEXT,
    category    TEXT NOT NULL DEFAULT 'symmedia',
    path_map    TEXT NOT NULL DEFAULT '[]',
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    priority    INTEGER NOT NULL DEFAULT 25,
    last_error  TEXT,
    last_ok_at  INTEGER,
    created_at  INTEGER NOT NULL,
    options     TEXT NOT NULL DEFAULT '{}'
) STRICT;
INSERT INTO download_client_new (id, name, kind, url, username, category, path_map, enabled,
    priority, last_error, last_ok_at, created_at)
    SELECT id, name, kind, url, username, category, path_map, enabled, priority, last_error,
           last_ok_at, created_at FROM download_client;
DROP TABLE download_client;
ALTER TABLE download_client_new RENAME TO download_client;

UPDATE download SET client_id = (SELECT k.client_id FROM keep_client_ref k WHERE k.id = download.id)
    WHERE id IN (SELECT id FROM keep_client_ref);
DROP TABLE keep_client_ref;
