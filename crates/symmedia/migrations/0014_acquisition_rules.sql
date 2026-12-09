-- Rules and decisions (M2a phase 3; R04, R21, R37, D29). Device profiles say what the household
-- plays and feed the codec rule; quality profiles hold the hard rules and preferences; every
-- decision is stored with its reasons; the blocklist keeps rejected releases out.
CREATE TABLE device_profile (
    id           INTEGER PRIMARY KEY,
    name         TEXT NOT NULL UNIQUE COLLATE NOCASE,
    video_codecs TEXT NOT NULL,
    audio_codecs TEXT NOT NULL,
    hdr          INTEGER NOT NULL DEFAULT 0 CHECK (hdr IN (0, 1)),
    max_height   INTEGER NOT NULL,
    created_at   INTEGER NOT NULL
) STRICT;

-- Apple devices play H.264 and HEVC in hardware (D29, ADR 0002).
INSERT INTO device_profile (name, video_codecs, audio_codecs, hdr, max_height, created_at)
VALUES ('Apple', '["h264","hevc"]', '["aac","ac3","eac3","alac","mp3","flac"]', 1, 2160,
        CAST(strftime('%s', 'now') AS INTEGER));

CREATE TABLE quality_profile (
    id                   INTEGER PRIMARY KEY,
    name                 TEXT NOT NULL UNIQUE COLLATE NOCASE,
    min_height           INTEGER NOT NULL,
    max_height           INTEGER NOT NULL,
    preferred_height     INTEGER NOT NULL,
    upgrade_until_height INTEGER NOT NULL,
    forbidden_sources    TEXT NOT NULL DEFAULT '[]',
    allow_poor_dubs      INTEGER NOT NULL DEFAULT 0 CHECK (allow_poor_dubs IN (0, 1)),
    prefer_hevc          INTEGER NOT NULL DEFAULT 0 CHECK (prefer_hevc IN (0, 1)),
    min_size_mb          INTEGER,
    max_size_mb          INTEGER,
    created_at           INTEGER NOT NULL,
    CHECK (min_height <= preferred_height AND preferred_height <= max_height)
) STRICT;

INSERT INTO quality_profile (name, min_height, max_height, preferred_height, upgrade_until_height,
                             created_at)
VALUES ('Standard', 720, 2160, 1080, 1080, CAST(strftime('%s', 'now') AS INTEGER));

-- NULL: the first quality profile.
ALTER TABLE library ADD COLUMN quality_profile_id INTEGER
    REFERENCES quality_profile (id) ON DELETE SET NULL;

CREATE TABLE release_decision (
    id          INTEGER PRIMARY KEY,
    wanted_id   INTEGER REFERENCES wanted (id) ON DELETE CASCADE,
    run_id      TEXT NOT NULL,
    indexer     TEXT NOT NULL,
    name        TEXT NOT NULL,
    size_mb     INTEGER,
    outcome     TEXT NOT NULL CHECK (outcome IN ('chosen', 'accepted', 'rejected')),
    rules       TEXT NOT NULL DEFAULT '[]',
    preferences TEXT NOT NULL DEFAULT '[]',
    to_verify   TEXT NOT NULL DEFAULT '[]',
    score       INTEGER NOT NULL,
    created_at  INTEGER NOT NULL
) STRICT;

CREATE INDEX release_decision_wanted ON release_decision (wanted_id, created_at);

-- `release_key` is the lowercased name: the same release from another indexer stays blocked.
CREATE TABLE blocklist (
    id          INTEGER PRIMARY KEY,
    release_key TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    wanted_id   INTEGER REFERENCES wanted (id) ON DELETE SET NULL,
    reason      TEXT NOT NULL,
    created_by  INTEGER REFERENCES account (id) ON DELETE SET NULL,
    created_at  INTEGER NOT NULL,
    until       INTEGER
) STRICT;
