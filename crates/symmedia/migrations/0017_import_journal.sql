-- Import and the journal (M2a phase 6; R04 to R06, ADR 0004). Every destructive file operation
-- writes a journal row first (planned), then moves the file into `.symmedia-trash` on the same
-- volume (done), and only then changes the catalog. A failed move leaves the row `open` and
-- visible; there is no fallback to deleting.
CREATE TABLE journal (
    id         INTEGER PRIMARY KEY,
    operation  TEXT NOT NULL CHECK (operation IN ('trash', 'restore', 'delete', 'rename')),
    source     TEXT NOT NULL,
    target     TEXT NOT NULL,
    state      TEXT NOT NULL DEFAULT 'planned'
               CHECK (state IN ('planned', 'done', 'open', 'closed')),
    reason     TEXT NOT NULL,
    error      TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX journal_state ON journal (state, id);

CREATE TABLE trash_item (
    journal_id      INTEGER PRIMARY KEY REFERENCES journal (id),
    origin          TEXT NOT NULL,
    trash_path      TEXT NOT NULL,
    library_id      INTEGER REFERENCES library (id) ON DELETE SET NULL,
    title_id        INTEGER REFERENCES title (id) ON DELETE SET NULL,
    size            INTEGER NOT NULL,
    deletable_after INTEGER NOT NULL,
    state           TEXT NOT NULL DEFAULT 'trashed' CHECK (state IN ('trashed', 'restored', 'deleted'))
) STRICT;

ALTER TABLE download ADD COLUMN imported_path TEXT;
