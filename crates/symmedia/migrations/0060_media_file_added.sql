-- When a file came into a library the server already knew (Unix seconds), for the cleanup rules:
-- a viewing from before says nothing about it. 0: there since the first scan or this column.
ALTER TABLE media_file ADD COLUMN added_at INTEGER NOT NULL DEFAULT 0;
