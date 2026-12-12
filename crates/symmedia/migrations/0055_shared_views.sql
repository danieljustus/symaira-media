-- A profile may show what it has seen and rated to the other accounts of this server (issue #1,
-- D101): the precursor of friends across servers (R36). Off until the profile turns it on; the
-- viewing history stays private otherwise (D48).
ALTER TABLE profile ADD COLUMN share_views INTEGER NOT NULL DEFAULT 0;
