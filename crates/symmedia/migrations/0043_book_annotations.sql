-- Highlights, notes and bookmarks per profile and work (Leser nativ, D91).
--
-- The device makes the id: a lowercase UUID, the same on every device, so the key
-- `(profile_id, id)` needs no server-side identity. Changes travel as whole rows with the
-- device's `updated_at`; the newer row wins and the older one is answered with the stored row.
-- Deleting is a tombstone (`deleted`), so the other devices learn about it. `file_id` may go
-- away with a rescan; the annotation stays and finds its text again through `quote`.
CREATE TABLE book_annotation (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    id         TEXT NOT NULL,
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    file_id    INTEGER REFERENCES media_file (id) ON DELETE SET NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('highlight', 'bookmark')),
    -- JSON object, at most 1024 bytes: EPUB `{"spine": 3, "start": 120, "end": 180}`,
    -- bookmark `{"spine": 3, "offset": 120}`, PDF `{"page": 12, "start": 40, "end": 95}`.
    locator    TEXT NOT NULL,
    quote      TEXT,
    note       TEXT,
    color      TEXT CHECK (color IN ('yellow', 'green', 'blue', 'pink', 'purple')),
    -- Index into the table of contents of the format, or empty.
    chapter    INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted    INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1)),
    PRIMARY KEY (profile_id, id)
) STRICT;

CREATE INDEX book_annotation_title ON book_annotation (profile_id, title_id);
