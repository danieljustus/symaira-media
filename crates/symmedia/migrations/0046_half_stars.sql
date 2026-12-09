-- Half stars (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA): a rating from 0.5 to 5 in steps of a
-- half. SQLite cannot change a CHECK or a STRICT column type, so `title_stars` is rebuilt, as
-- `command` in 0037; nothing refers to it, whole stars carry over unchanged.
CREATE TABLE title_stars_new (
    profile_id INTEGER NOT NULL REFERENCES profile (id) ON DELETE CASCADE,
    title_id   INTEGER NOT NULL REFERENCES title (id) ON DELETE CASCADE,
    stars      REAL NOT NULL
               CHECK (stars BETWEEN 0.5 AND 5 AND stars * 2 = CAST(stars * 2 AS INTEGER)),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (profile_id, title_id)
) STRICT;
INSERT INTO title_stars_new SELECT profile_id, title_id, stars, updated_at FROM title_stars;
DROP TABLE title_stars;
ALTER TABLE title_stars_new RENAME TO title_stars;
