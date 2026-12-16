-- Watch now (D108): a film wish made only to watch it. The built-in Usenet engine fetches only
-- the first article of each file and what the player reads; "keep" clears the mark, then the
-- download completes and imports like any wish. An unkept one is removed after use.
ALTER TABLE wanted ADD COLUMN watch_now INTEGER NOT NULL DEFAULT 0 CHECK (watch_now IN (0, 1));
