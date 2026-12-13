-- The YouTube trailer TMDB names for a film or series whose Wikidata item has none (D105),
-- for the trailer button next to Play. `youtube_id` NULL: TMDB knows none (or the lookup
-- failed); `refresh_at` says when to ask again. Display only, never for agents (ADR 0006).
CREATE TABLE tmdb_trailer (
    kind        TEXT NOT NULL CHECK (kind IN ('movie', 'series')),
    wikidata_id TEXT NOT NULL,
    youtube_id  TEXT,
    refresh_at  INTEGER NOT NULL,
    PRIMARY KEY (kind, wikidata_id)
) STRICT;
