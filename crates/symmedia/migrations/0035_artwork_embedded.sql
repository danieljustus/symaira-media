-- Covers embedded in the book files themselves (EPUB cover image, picture tag of audio files)
-- join the sources of `artwork`: `embedded`. Like TMDB and Open Library images they are copied
-- into `<data dir>/artwork/<title>/poster.<ext>`; a `cover.jpg` next to the files still wins
-- and the network is only asked when there is none. SQLite cannot change a CHECK, so the table
-- is rebuilt (nothing refers to it). `aspect` is width divided by height of the image (read from
-- the JPEG or PNG header; NULL when unknown), so clients can draw square audiobook tiles.
CREATE TABLE artwork_new (
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('poster', 'backdrop', 'logo')),
    source     TEXT NOT NULL CHECK (source IN ('local', 'embedded', 'tmdb', 'tvmaze', 'openlibrary')),
    path       TEXT NOT NULL,
    mime       TEXT NOT NULL,
    version    TEXT NOT NULL,
    aspect     REAL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (title_id, kind)
) STRICT;
INSERT INTO artwork_new (title_id, kind, source, path, mime, version, fetched_at)
    SELECT title_id, kind, source, path, mime, version, fetched_at FROM artwork;
DROP TABLE artwork;
ALTER TABLE artwork_new RENAME TO artwork;
