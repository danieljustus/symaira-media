-- Provider history imports (M4 phase 2, R15, ADR 0005). The app sends normalized entries; the
-- server matches them to titles. 'pending' waits for the open-metadata lookup, 'unmatched' for a
-- person, 'ignored' stays out of the history.
ALTER TABLE view_event ADD COLUMN match_state TEXT NOT NULL DEFAULT 'matched'
    CHECK (match_state IN ('matched', 'pending', 'unmatched', 'ignored'));
-- Entries of the same show or film share a group, so one decision covers all of them.
ALTER TABLE view_event ADD COLUMN group_key TEXT;
ALTER TABLE view_event ADD COLUMN label TEXT;
ALTER TABLE view_event ADD COLUMN kind_hint TEXT;
ALTER TABLE view_event ADD COLUMN season INTEGER;
ALTER TABLE view_event ADD COLUMN episode_number INTEGER;
ALTER TABLE view_event ADD COLUMN episode_title TEXT;

CREATE INDEX view_event_group ON view_event (profile_id, group_key, match_state);

-- The provider account a profile imports from. A different account is refused until the
-- person confirms it, so a borrowed login never fills the wrong history (R15).
CREATE TABLE provider_link (
    profile_id     INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    provider       TEXT NOT NULL,
    account_key    TEXT NOT NULL,
    account_label  TEXT,
    last_import_at INTEGER NOT NULL,
    PRIMARY KEY (profile_id, provider)
) STRICT;
