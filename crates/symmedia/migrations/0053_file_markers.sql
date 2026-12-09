-- Intro and credits of video files (D96): from named chapters or found by comparing the audio
-- of the episodes of a season. `size` and `mtime` tie a row to the analysed file, so a changed
-- file counts as not analysed; `version` is the analysis that wrote it. `markers` is a JSON
-- array of {kind, start, end}, empty when nothing was found.
CREATE TABLE file_markers (
    file_id     INTEGER PRIMARY KEY REFERENCES media_file (id) ON DELETE CASCADE,
    size        INTEGER NOT NULL,
    mtime       INTEGER NOT NULL,
    version     INTEGER NOT NULL,
    markers     TEXT NOT NULL DEFAULT '[]',
    analysed_at INTEGER NOT NULL
) STRICT;
