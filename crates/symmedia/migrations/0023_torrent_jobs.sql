-- Torrents of the built-in torrent engine (M2b phase 5, spike S9). The torrent file (or magnet
-- link) is kept, so a restart adds it again and librqbit checks what is already on disk.
-- librqbit's upload counter starts at 0 in every run, so the engine keeps the totals for ratio
-- and seed time here. `active`: downloading or seeding; `seeded`: a limit was reached, the
-- files wait until the import is done, then go with the row. `dir` is the torrent's own folder
-- inside the download folder.
CREATE TABLE torrent_job (
    id           INTEGER PRIMARY KEY,
    info_hash    TEXT NOT NULL UNIQUE,
    name         TEXT NOT NULL,
    dir          TEXT NOT NULL,
    source       BLOB NOT NULL,
    magnet       INTEGER NOT NULL CHECK (magnet IN (0, 1)),
    state        TEXT NOT NULL CHECK (state IN ('active', 'seeded')),
    uploaded     INTEGER NOT NULL DEFAULT 0,
    seed_secs    INTEGER NOT NULL DEFAULT 0,
    size         INTEGER,
    stop_reason  TEXT,
    created_at   INTEGER NOT NULL,
    completed_at INTEGER,
    seeded_at    INTEGER
) STRICT;
