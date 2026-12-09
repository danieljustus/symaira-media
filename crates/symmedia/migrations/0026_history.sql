-- Shared history, stars and watchlist per profile (M4 phase 1, R16).
-- A view comes from local playback ('local', item_key 'file:<id>') or later from a provider
-- import (ADR 0005); title_id stays NULL until an imported entry is matched.
CREATE TABLE view_event (
    id         INTEGER PRIMARY KEY,
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    title_id   INTEGER REFERENCES title (id) ON DELETE SET NULL,
    episode_id INTEGER REFERENCES episode (id) ON DELETE SET NULL,
    source     TEXT NOT NULL,
    item_key   TEXT NOT NULL,
    watched_at INTEGER NOT NULL,
    UNIQUE (profile_id, source, item_key, watched_at)
) STRICT;

CREATE INDEX view_event_profile ON view_event (profile_id, watched_at);
CREATE INDEX view_event_title ON view_event (title_id);

CREATE TABLE title_stars (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    stars      INTEGER NOT NULL CHECK (stars BETWEEN 1 AND 5),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (profile_id, title_id)
) STRICT;

CREATE TABLE watchlist (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    added_at   INTEGER NOT NULL,
    PRIMARY KEY (profile_id, title_id)
) STRICT;
