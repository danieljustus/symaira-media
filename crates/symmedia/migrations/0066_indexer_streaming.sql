-- D136. Some indexers forbid streaming from Usenet. With `streaming` off, what comes from one plays
-- once it is downloaded and imported, and "Watch Now" does not take it.
ALTER TABLE indexer ADD COLUMN streaming INTEGER NOT NULL DEFAULT 1 CHECK (streaming IN (0, 1));
