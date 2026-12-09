-- In-flight NNTP workers and download rows keep the job ID after removal.
-- SQLite must not recycle that ID for a different NZB.
ALTER TABLE usenet_part RENAME TO usenet_part_old;
ALTER TABLE usenet_job RENAME TO usenet_job_old;

CREATE TABLE usenet_job (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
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

INSERT INTO usenet_job SELECT * FROM usenet_job_old;
INSERT INTO usenet_part SELECT * FROM usenet_part_old;
DROP TABLE usenet_part_old;
DROP TABLE usenet_job_old;

-- Include deleted jobs still referenced by the activity history.
DELETE FROM sqlite_sequence WHERE name = 'usenet_job';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'usenet_job', MAX(
    COALESCE((SELECT MAX(id) FROM usenet_job), 0),
    COALESCE((SELECT MAX(CAST(d.client_ref AS INTEGER)) FROM download d
              JOIN download_client c ON c.id = d.client_id WHERE c.kind = 'usenet'), 0)
);