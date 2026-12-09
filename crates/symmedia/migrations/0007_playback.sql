-- Playback (phase 7): sessions with the decision and its reason (R09), progress per profile (R11),
-- cached seek points for HLS segmentation (derived data, rebuildable).
CREATE TABLE play_session (
    id           INTEGER PRIMARY KEY,
    token_hash   TEXT NOT NULL UNIQUE,
    -- The login session the playback belongs to: signing out or a lock ends the stream (R53).
    session_hash TEXT NOT NULL,
    account_id   INTEGER NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    profile_id   INTEGER REFERENCES profile (id) ON DELETE SET NULL,
    file_id      INTEGER NOT NULL REFERENCES media_file (id) ON DELETE CASCADE,
    mode         TEXT NOT NULL CHECK (mode IN ('direct', 'remux', 'audio_transcode', 'video_transcode')),
    reason       TEXT NOT NULL,
    video_stream INTEGER NOT NULL,
    audio_stream INTEGER,
    video_kbps   INTEGER,
    remote       INTEGER NOT NULL DEFAULT 0,
    init_segment BLOB,
    started_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    ended_at     INTEGER
) STRICT;

CREATE INDEX play_session_active ON play_session (account_id, ended_at, last_seen_at);

CREATE TABLE progress (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    file_id    INTEGER NOT NULL REFERENCES media_file (id) ON DELETE CASCADE,
    position   REAL NOT NULL,
    duration   REAL,
    watched    INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (profile_id, file_id)
) STRICT;

CREATE TABLE seek_index (
    file_id    INTEGER PRIMARY KEY REFERENCES media_file (id) ON DELETE CASCADE,
    size       INTEGER NOT NULL,
    mtime      INTEGER NOT NULL,
    points     TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

-- Preferred audio languages per profile, ISO 639-2 (R12).
ALTER TABLE profile ADD COLUMN languages TEXT NOT NULL DEFAULT '[]';
