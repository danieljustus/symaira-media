-- Shared watching across multiple profiles of one account on one device (issue #77).
-- Progress and view_event remain per profile; together_view records who watched together.

CREATE TABLE together_view (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    file_id INTEGER NOT NULL REFERENCES media_file(id) ON DELETE CASCADE,
    title_id INTEGER NOT NULL REFERENCES title(id) ON DELETE CASCADE,
    episode_id INTEGER REFERENCES episode(id) ON DELETE SET NULL,
    host_profile_id INTEGER REFERENCES profile(id) ON DELETE SET NULL,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    source TEXT NOT NULL DEFAULT 'device' CHECK (source IN ('device', 'together'))
) STRICT;

CREATE INDEX idx_together_view_account_open
    ON together_view (account_id, ended_at, started_at DESC);

CREATE TABLE together_member (
    view_id INTEGER NOT NULL REFERENCES together_view(id) ON DELETE CASCADE,
    profile_id INTEGER NOT NULL REFERENCES profile(id) ON DELETE CASCADE,
    PRIMARY KEY (view_id, profile_id)
) STRICT;

CREATE INDEX idx_together_member_profile
    ON together_member (profile_id);
