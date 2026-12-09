-- Cover art and overview text of titles (ADR 0006: images and the overview may come from TMDB,
-- for display only; the agent contract never carries them).
--
-- `artwork` holds the chosen image per title and kind. A `local` image stays where the library
-- keeps it (`path` is absolute, served fresh); every other source is copied into
-- `<data dir>/artwork/<title>/<kind>.<ext>` (`path` relative to the data dir). `version` changes
-- whenever the image changes and ends up in the URL the clients cache by.
CREATE TABLE artwork (
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('poster', 'backdrop', 'logo')),
    source     TEXT NOT NULL CHECK (source IN ('local', 'tmdb', 'tvmaze', 'openlibrary')),
    path       TEXT NOT NULL,
    mime       TEXT NOT NULL,
    version    TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (title_id, kind)
) STRICT;

-- What the last lookup of a title found out. `next_check_at` is when to look again (7 days
-- after a lookup that found nothing, an hour after a failed one); NULL means nothing is left
-- to find. `with_tmdb` says whether TMDB was asked, so setting the key re-checks the rest.
CREATE TABLE artwork_lookup (
    title_id      INTEGER PRIMARY KEY REFERENCES title (id) ON DELETE CASCADE,
    checked_at    INTEGER NOT NULL,
    next_check_at INTEGER,
    with_tmdb     INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX artwork_lookup_due ON artwork_lookup (next_check_at);

-- Overview text; its source is the `overview` row in `field_source` (only `tmdb` for now; the plot
-- of a Kodi NFO written by a TMDB scraper counts as such). The `logo` kind (transparent title
-- logo) exists for local files only.
ALTER TABLE title ADD COLUMN overview TEXT;
