-- Guest watch-session joins and guest foreign views (issue #79).
-- Guests keep their own visits in foreign_view separated from the host's history,
-- grouped per (profile, title, episode, host) and cascaded on profile/account delete (R54).

ALTER TABLE watch_member ADD COLUMN kind TEXT NOT NULL DEFAULT 'household' CHECK (kind IN ('household', 'guest'));
ALTER TABLE watch_member ADD COLUMN account_id INTEGER REFERENCES account(id) ON DELETE CASCADE;

ALTER TABLE watch_session ADD COLUMN guest_code_hash TEXT;
ALTER TABLE watch_session ADD COLUMN guest_code_expires_at INTEGER;
ALTER TABLE watch_session ADD COLUMN guest_code_used INTEGER NOT NULL DEFAULT 0;

CREATE INDEX idx_watch_session_guest_hash
    ON watch_session (guest_code_hash);

CREATE TABLE foreign_view (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    profile_id INTEGER NOT NULL REFERENCES profile(id) ON DELETE CASCADE,
    title_id INTEGER NOT NULL REFERENCES title(id) ON DELETE CASCADE,
    episode_id INTEGER REFERENCES episode(id) ON DELETE SET NULL,
    episode_key INTEGER NOT NULL DEFAULT 0,
    file_id INTEGER REFERENCES media_file(id) ON DELETE SET NULL,
    file_size INTEGER,
    host_server_id TEXT NOT NULL,
    host_label TEXT NOT NULL,
    position REAL NOT NULL DEFAULT 0,
    duration REAL,
    watched_at INTEGER NOT NULL,
    UNIQUE(profile_id, title_id, episode_key, host_server_id, host_label)
) STRICT;

CREATE INDEX idx_foreign_view_profile
    ON foreign_view (profile_id, watched_at DESC);
