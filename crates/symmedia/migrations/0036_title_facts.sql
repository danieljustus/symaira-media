-- Facts of a title for its page (TestFlight feedback AHi1pFYaVGBzld1zsBqCc-U): genres, review
-- scores, cast with roles, directors, studios, countries and the trailer, all from the Wikidata
-- item of the title (open source, so agents may read them; the portraits are for people only).
--
-- `facts` is the JSON as the server serves it, NULL while nothing was ever fetched. A fetch is
-- repeated when `refresh_at` has passed: 30 days after a success, an hour after a failure (the
-- old facts stay), a day after "no such item". Titles without a Wikidata id have no row.
CREATE TABLE title_facts (
    title_id   INTEGER PRIMARY KEY REFERENCES title (id) ON DELETE CASCADE,
    facts      TEXT,
    fetched_at INTEGER,
    refresh_at INTEGER NOT NULL
) STRICT;

-- The Commons image of an actor (Wikidata P18), known from the facts of some title. The portrait
-- route serves only people listed here, so it is no proxy for arbitrary Commons files; the
-- picture itself is cached in `<data dir>/artwork/people/<qid>.<ext>`.
CREATE TABLE person_photo (
    qid  TEXT PRIMARY KEY,
    file TEXT NOT NULL
) STRICT;
