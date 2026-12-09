-- Quality replacements are per file, not exclusive with an already fulfilled ordinary wish.
ALTER TABLE wanted ADD COLUMN replacement TEXT CHECK (replacement IS NULL OR json_valid(replacement));
DROP INDEX wanted_open_wikidata;
CREATE UNIQUE INDEX wanted_open_wikidata ON wanted (wikidata_id, coalesce(format, ''))
    WHERE wikidata_id IS NOT NULL AND state <> 'cancelled' AND scope IS NULL AND replacement IS NULL;
DROP INDEX wanted_open_tvmaze;
CREATE UNIQUE INDEX wanted_open_tvmaze ON wanted (tvmaze_id)
    WHERE tvmaze_id IS NOT NULL AND state <> 'cancelled' AND scope IS NULL AND replacement IS NULL;
CREATE UNIQUE INDEX wanted_replacement_file ON wanted (json_extract(replacement, '$.file_id'))
    WHERE replacement IS NOT NULL AND state IN ('monitored', 'downloading');
