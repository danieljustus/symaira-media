-- Age ratings (R14, phase 6). One row per title and rating system from Wikidata (systems with
-- a reliable mapping, spike S5) plus an optional manual age set by a parent ('manual').
-- The manual age wins over every system; titles without an age stay hidden in kids profiles.
CREATE TABLE title_rating (
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    system     TEXT NOT NULL,
    country    TEXT,
    value      TEXT,
    min_age    INTEGER NOT NULL CHECK (min_age BETWEEN 0 AND 21),
    set_by     INTEGER REFERENCES account (id) ON DELETE SET NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (title_id, system)
) STRICT;

-- Titles imported before this migration get their ratings fetched once.
ALTER TABLE title ADD COLUMN ratings_checked INTEGER NOT NULL DEFAULT 0;
