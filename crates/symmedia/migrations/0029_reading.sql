-- Reading and listening (Stufe 2 phase 3, R27, R28, D65).
--
-- Opening a book file gives a token like playback does (0007): the browser's audio element, a
-- reader frame and AVPlayer fetch by URL without headers. The token belongs to a login session;
-- signing out or a lock ends it with the next request (R53).
CREATE TABLE book_session (
    id           INTEGER PRIMARY KEY,
    token_hash   TEXT NOT NULL UNIQUE,
    session_hash TEXT NOT NULL,
    account_id   INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    file_id      INTEGER NOT NULL REFERENCES media_file (id) ON DELETE CASCADE,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL
) STRICT;

CREATE INDEX book_session_seen ON book_session (last_seen_at);

-- Progress per profile, work and format. `locator` is where the reader or player stands
-- (JSON: e-book `{"spine": 3, "fraction": 0.4}` or `{"page": 12}`, audiobook
-- `{"position": 812.5}` across the whole format), `chapter` the index into the format's
-- chapters, `fraction` the share of the format done.
CREATE TABLE book_progress (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    format     TEXT NOT NULL CHECK (format IN ('ebook', 'audiobook')),
    file_id    INTEGER REFERENCES media_file (id) ON DELETE SET NULL,
    locator    TEXT NOT NULL,
    chapter    INTEGER,
    fraction   REAL NOT NULL CHECK (fraction BETWEEN 0 AND 1),
    finished   INTEGER NOT NULL DEFAULT 0 CHECK (finished IN (0, 1)),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (profile_id, title_id, format)
) STRICT;

CREATE INDEX book_progress_recent ON book_progress (profile_id, finished, updated_at);
