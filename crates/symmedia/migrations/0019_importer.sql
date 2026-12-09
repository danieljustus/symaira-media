-- Importer (M2a phase 8; R07, D23). A preview is a read-only snapshot of Sonarr, Radarr,
-- Prowlarr or Mediarium; the takeover applies exactly that snapshot. The source's API key lives
-- in the secret store as `importer:<id>:key` until the takeover (Prowlarr feeds need it) and is
-- removed afterwards.
CREATE TABLE importer_preview (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL CHECK (kind IN ('sonarr', 'radarr', 'prowlarr', 'mediarium')),
    url        TEXT NOT NULL,
    snapshot   TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    applied_at INTEGER,
    result     TEXT
) STRICT;
