-- Books wished by title and authors (#47): a book no open source has an item for carries neither
-- a Wikidata nor a TVmaze id. SQLite cannot change a CHECK, and widening one leaves every stored
-- row valid, so the schema text is edited directly, as in 0028.
PRAGMA writable_schema = ON;
UPDATE sqlite_schema
SET sql = replace(sql, 'CHECK (wikidata_id IS NOT NULL OR tvmaze_id IS NOT NULL)',
                       'CHECK (wikidata_id IS NOT NULL OR tvmaze_id IS NOT NULL OR kind = ''book'')')
WHERE type = 'table' AND name = 'wanted';
PRAGMA writable_schema = RESET;

-- Such wishes are told apart by name. Creating the index also bumps the schema cookie, so other
-- connections reload the edited text.
CREATE INDEX wanted_book_name ON wanted (name COLLATE NOCASE) WHERE kind = 'book';
