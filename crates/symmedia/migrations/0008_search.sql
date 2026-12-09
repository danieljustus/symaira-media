-- Title search (D66): FTS5 over name and original name, accents ignored. External content table,
-- kept in step with `title` by triggers; derived data that `rebuild` can recreate.
CREATE VIRTUAL TABLE title_fts USING fts5(
    name,
    original_name,
    content = 'title',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);

INSERT INTO title_fts (rowid, name, original_name) SELECT id, name, original_name FROM title;

CREATE TRIGGER title_fts_insert AFTER INSERT ON title BEGIN
    INSERT INTO title_fts (rowid, name, original_name) VALUES (new.id, new.name, new.original_name);
END;

CREATE TRIGGER title_fts_delete AFTER DELETE ON title BEGIN
    INSERT INTO title_fts (title_fts, rowid, name, original_name)
    VALUES ('delete', old.id, old.name, old.original_name);
END;

CREATE TRIGGER title_fts_update AFTER UPDATE OF name, original_name ON title BEGIN
    INSERT INTO title_fts (title_fts, rowid, name, original_name)
    VALUES ('delete', old.id, old.name, old.original_name);
    INSERT INTO title_fts (rowid, name, original_name) VALUES (new.id, new.name, new.original_name);
END;
