-- Original language of a wish's title (ISO 639-2/B), read from TVmaze on its first search.
-- A release without a language tag carries it, so a German production named only by its
-- title counts as German instead of English.

ALTER TABLE wanted ADD COLUMN original_language TEXT;
