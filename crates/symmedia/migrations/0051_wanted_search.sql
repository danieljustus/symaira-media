-- Re-search of wishes that stay without a release (#91). The first search of a wish runs once;
-- when it finds nothing (indexer limit, indexer down, release not posted yet) the wish used to
-- stay monitored forever. These columns let the slow re-search pick wishes whose last search is
-- older than a day and let the web show when it ran and what it found.
ALTER TABLE wanted ADD COLUMN last_search_at INTEGER;
ALTER TABLE wanted ADD COLUMN last_search_candidates INTEGER;
ALTER TABLE wanted ADD COLUMN last_search_accepted INTEGER;
