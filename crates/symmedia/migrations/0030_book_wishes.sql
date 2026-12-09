-- Book wishes (Stufe 2 phase 6, D64, R01, R52). A book wish names a work (Wikidata id) and one
-- format; E-Book and audiobook of the same work are separate wishes.
ALTER TABLE wanted ADD COLUMN format TEXT CHECK (format IN ('ebook', 'audiobook'));
-- Authors as a JSON list of names, for the release names.
ALTER TABLE wanted ADD COLUMN authors TEXT NOT NULL DEFAULT '[]';

DROP INDEX wanted_open_wikidata;
CREATE UNIQUE INDEX wanted_open_wikidata ON wanted (wikidata_id, coalesce(format, ''))
    WHERE wikidata_id IS NOT NULL AND state <> 'cancelled';

-- Newznab categories for books: 7020 Books/EBook, 3030 Audio/Audiobook.
ALTER TABLE indexer ADD COLUMN book_categories TEXT NOT NULL DEFAULT '[7020]';
ALTER TABLE indexer ADD COLUMN audiobook_categories TEXT NOT NULL DEFAULT '[3030]';

-- Whoever may wish films may wish books, with the same quota; the auto right likewise. Stored
-- permission sets are read whole (0002), so the new rights go into the JSON.
UPDATE account SET permissions = json_insert(permissions, '$.rights[#]', 'request.book')
WHERE EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.movie')
  AND NOT EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.book');
UPDATE account SET permissions = json_insert(permissions, '$.rights[#]', 'request.auto.book')
WHERE EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.auto.movie')
  AND NOT EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.auto.book');
UPDATE account SET permissions = json_insert(permissions, '$.quotas[#]', json_object(
        'kind', 'book',
        'count', (SELECT json_extract(value, '$.count') FROM json_each(permissions, '$.quotas')
                  WHERE json_extract(value, '$.kind') = 'movie' LIMIT 1),
        'period_days', (SELECT json_extract(value, '$.period_days') FROM json_each(permissions, '$.quotas')
                        WHERE json_extract(value, '$.kind') = 'movie' LIMIT 1)))
WHERE EXISTS (SELECT 1 FROM json_each(permissions, '$.quotas') WHERE json_extract(value, '$.kind') = 'movie')
  AND NOT EXISTS (SELECT 1 FROM json_each(permissions, '$.quotas') WHERE json_extract(value, '$.kind') = 'book');

UPDATE invitation SET permissions = json_insert(permissions, '$.rights[#]', 'request.book')
WHERE EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.movie')
  AND NOT EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.book');
UPDATE invitation SET permissions = json_insert(permissions, '$.rights[#]', 'request.auto.book')
WHERE EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.auto.movie')
  AND NOT EXISTS (SELECT 1 FROM json_each(permissions, '$.rights') WHERE value = 'request.auto.book');
UPDATE invitation SET permissions = json_insert(permissions, '$.quotas[#]', json_object(
        'kind', 'book',
        'count', (SELECT json_extract(value, '$.count') FROM json_each(permissions, '$.quotas')
                  WHERE json_extract(value, '$.kind') = 'movie' LIMIT 1),
        'period_days', (SELECT json_extract(value, '$.period_days') FROM json_each(permissions, '$.quotas')
                        WHERE json_extract(value, '$.kind') = 'movie' LIMIT 1)))
WHERE EXISTS (SELECT 1 FROM json_each(permissions, '$.quotas') WHERE json_extract(value, '$.kind') = 'movie')
  AND NOT EXISTS (SELECT 1 FROM json_each(permissions, '$.quotas') WHERE json_extract(value, '$.kind') = 'book');
