-- Scoped wishes are checked for overlap in the same transaction as their insertion.
ALTER TABLE wanted ADD COLUMN scope TEXT CHECK (scope IS NULL OR json_valid(scope));
DROP INDEX wanted_open_wikidata;
CREATE UNIQUE INDEX wanted_open_wikidata ON wanted (wikidata_id, coalesce(format, ''))
    WHERE wikidata_id IS NOT NULL AND state <> 'cancelled' AND scope IS NULL;
DROP INDEX wanted_open_tvmaze;
CREATE UNIQUE INDEX wanted_open_tvmaze ON wanted (tvmaze_id)
    WHERE tvmaze_id IS NOT NULL AND state <> 'cancelled' AND scope IS NULL;
