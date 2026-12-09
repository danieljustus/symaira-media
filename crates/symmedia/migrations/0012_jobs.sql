-- Durable job queue (04a `jobs`, M2a phase 1). One row per unit of background work.
-- `generation` grows with every lease, so a finished worker whose lease was taken over
-- cannot overwrite the newer run. `key` deduplicates: at most one open job per key.
CREATE TABLE job (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL,
    key         TEXT NOT NULL,
    payload     TEXT NOT NULL DEFAULT '{}',
    state       TEXT NOT NULL DEFAULT 'pending'
                CHECK (state IN ('pending', 'leased', 'done', 'dead')),
    run_after   INTEGER NOT NULL,
    lease_until INTEGER,
    generation  INTEGER NOT NULL DEFAULT 0,
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    result      TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX job_open_key ON job (key) WHERE state IN ('pending', 'leased');
CREATE INDEX job_due ON job (state, run_after);
