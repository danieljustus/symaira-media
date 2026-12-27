-- What a profile thinks of a title beyond its stars (D129): stars per aspect as a JSON object
-- ({"story":4.5}) and a note. No row when there is neither.
CREATE TABLE title_review (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    aspects    TEXT NOT NULL CHECK (json_valid(aspects)),
    note       TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (profile_id, title_id)
) STRICT;
