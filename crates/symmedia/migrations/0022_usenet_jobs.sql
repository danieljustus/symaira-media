-- Jobs of the built-in Usenet engine (M2b phase 3). The NZB is kept, so a restart rebuilds the
-- article list; `usenet_part` records finished articles (index into the NZB's article list) and
-- is cleared when the job ends. `dir` is the job's own folder inside the download folder.
CREATE TABLE usenet_job (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    dir         TEXT NOT NULL,
    nzb         BLOB NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('queued', 'completed', 'failed')),
    error       TEXT,
    created_at  INTEGER NOT NULL,
    finished_at INTEGER
) STRICT;

CREATE TABLE usenet_part (
    job_id INTEGER NOT NULL REFERENCES usenet_job (id) ON DELETE CASCADE,
    seg    INTEGER NOT NULL,
    PRIMARY KEY (job_id, seg)
) STRICT, WITHOUT ROWID;
