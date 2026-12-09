-- Books and audiobooks (Stufe 2, R27, R28, D64). Two library kinds, one title kind: a work
-- (`book`) whose files are its formats (`media_file.book` says which).
--
-- SQLite cannot change a CHECK. Rebuilding `library` or `title` is not possible inside a
-- migration: foreign keys are on, so dropping the old table would cascade into everything that
-- refers to it. Widening a CHECK leaves every stored row valid, which is the case SQLite documents
-- for editing the schema text directly (lang_altertable.html, "other kinds of table schema
-- changes"). RESET reloads the schema of this connection (ALTER TABLE below works on offsets of
-- the parsed text); the ALTER TABLE statements bump the schema cookie, so other connections
-- reload it too.
PRAGMA writable_schema = ON;
UPDATE sqlite_schema
SET sql = replace(sql, 'CHECK (kind IN (''movie'', ''series''))',
                       'CHECK (kind IN (''movie'', ''series'', ''book'', ''audiobook''))')
WHERE type = 'table' AND name = 'library';
UPDATE sqlite_schema
SET sql = replace(sql, 'CHECK (kind IN (''movie'', ''series''))',
                       'CHECK (kind IN (''movie'', ''series'', ''book''))')
WHERE type = 'table' AND name IN ('title', 'wanted');
UPDATE sqlite_schema
SET sql = replace(sql, 'CHECK (source IN (''tvmaze'', ''wikidata'', ''tmdb'', ''manual''))',
                       'CHECK (source IN (''tvmaze'', ''wikidata'', ''tmdb'', ''manual'', ''openlibrary'', ''file''))')
WHERE type = 'table' AND name = 'field_source';
PRAGMA writable_schema = RESET;

-- Authors as a JSON list of names, Open Library work id (`OL…W`) when the match was sure, and
-- when the open sources were last asked about a work from local files (NULL: not yet).
ALTER TABLE title ADD COLUMN authors TEXT NOT NULL DEFAULT '[]';
ALTER TABLE title ADD COLUMN openlibrary_id TEXT;
ALTER TABLE title ADD COLUMN looked_up_at INTEGER;
CREATE UNIQUE INDEX title_openlibrary ON title (openlibrary_id) WHERE openlibrary_id IS NOT NULL;

-- What the scan read from a book or audiobook file (format, title, authors, language, ISBN,
-- chapters, DRM); NULL for video files.
ALTER TABLE media_file ADD COLUMN book TEXT;

-- Search finds books by author too (D66): the index gets a third column.
DROP TRIGGER title_fts_insert;
DROP TRIGGER title_fts_delete;
DROP TRIGGER title_fts_update;
DROP TABLE title_fts;

CREATE VIRTUAL TABLE title_fts USING fts5(
    name,
    original_name,
    authors,
    content = 'title',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);

INSERT INTO title_fts (rowid, name, original_name, authors)
    SELECT id, name, original_name, authors FROM title;

CREATE TRIGGER title_fts_insert AFTER INSERT ON title BEGIN
    INSERT INTO title_fts (rowid, name, original_name, authors)
    VALUES (new.id, new.name, new.original_name, new.authors);
END;

CREATE TRIGGER title_fts_delete AFTER DELETE ON title BEGIN
    INSERT INTO title_fts (title_fts, rowid, name, original_name, authors)
    VALUES ('delete', old.id, old.name, old.original_name, old.authors);
END;

CREATE TRIGGER title_fts_update AFTER UPDATE OF name, original_name, authors ON title BEGIN
    INSERT INTO title_fts (title_fts, rowid, name, original_name, authors)
    VALUES ('delete', old.id, old.name, old.original_name, old.authors);
    INSERT INTO title_fts (rowid, name, original_name, authors)
    VALUES (new.id, new.name, new.original_name, new.authors);
END;
