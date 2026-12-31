-- Some indexers forbid fetching for anybody but the member. With `owner_only` on, one is asked and
-- used for wishes of the server's owner only, never for those of other accounts.
ALTER TABLE indexer ADD COLUMN owner_only INTEGER NOT NULL DEFAULT 0 CHECK (owner_only IN (0, 1));
