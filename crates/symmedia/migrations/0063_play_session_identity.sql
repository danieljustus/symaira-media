-- What the server keeps in memory for a playback, its subtitles and the segments being cut, is
-- filed under this id. Deleting a film deletes its playbacks, and SQLite gave their ids out again:
-- the next film came with the subtitles of the deleted one. AUTOINCREMENT never recycles an id, as
-- in 0042, whose sqlite_sequence it shares. Stored rows stay valid, so the schema text is edited
-- directly, as in 0028.
PRAGMA writable_schema = ON;
UPDATE sqlite_schema
SET sql = replace(sql, 'INTEGER PRIMARY KEY', 'INTEGER PRIMARY KEY AUTOINCREMENT')
WHERE type = 'table' AND name = 'play_session';
PRAGMA writable_schema = RESET;

-- Creating the index anew bumps the schema cookie, so other connections reload the edited text.
DROP INDEX play_session_active;
CREATE INDEX play_session_active ON play_session (account_id, ended_at, last_seen_at);
