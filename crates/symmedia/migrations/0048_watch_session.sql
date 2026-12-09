-- Multi-device household watch sessions (issue #78).
-- Join codes are stored only as hashes (auth::token_hash), single-use, valid 10 minutes.
-- All devices inside one watch session count as a single stream against account streams_max.

CREATE TABLE watch_session (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    file_id INTEGER NOT NULL REFERENCES media_file(id) ON DELETE CASCADE,
    title_id INTEGER NOT NULL REFERENCES title(id) ON DELETE CASCADE,
    episode_id INTEGER REFERENCES episode(id) ON DELETE SET NULL,
    host_profile_id INTEGER NOT NULL REFERENCES profile(id) ON DELETE CASCADE,
    host_device_id INTEGER REFERENCES device(id) ON DELETE SET NULL,
    join_code_hash TEXT NOT NULL,
    join_code_expires_at INTEGER NOT NULL,
    join_code_used INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'playing', 'paused', 'ended')),
    position REAL NOT NULL DEFAULT 0,
    duration REAL,
    playing INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_watch_session_account_state
    ON watch_session (account_id, state, expires_at);

CREATE INDEX idx_watch_session_join_hash
    ON watch_session (join_code_hash);

CREATE TABLE watch_member (
    session_id INTEGER NOT NULL REFERENCES watch_session(id) ON DELETE CASCADE,
    profile_id INTEGER NOT NULL REFERENCES profile(id) ON DELETE CASCADE,
    device_id INTEGER NOT NULL DEFAULT 0,
    joined_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, profile_id, device_id)
) STRICT;

CREATE INDEX idx_watch_member_profile
    ON watch_member (profile_id);

ALTER TABLE play_session ADD COLUMN watch_session_id INTEGER REFERENCES watch_session(id) ON DELETE SET NULL;
