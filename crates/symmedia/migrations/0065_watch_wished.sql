-- Watch now for what is wished already (D108): the wish is searched and fetched like one made only
-- to watch it, so that it starts as fast. Once it plays, or nothing does, it is an ordinary wish
-- again and stays.
ALTER TABLE wanted ADD COLUMN watch_keep INTEGER NOT NULL DEFAULT 0 CHECK (watch_keep IN (0, 1));
