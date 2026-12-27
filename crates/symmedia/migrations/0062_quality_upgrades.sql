-- Raising the films that are there (package Q): a quality profile may have the server replace
-- files below its target with better versions, one at a time.
ALTER TABLE quality_profile ADD COLUMN replace_existing INTEGER NOT NULL DEFAULT 0
    CHECK (replace_existing IN (0, 1));
-- Marks the wishes that rule made: they count against no quota, are no news when they arrive and
-- leave the waiting list at once when nothing is found. A closed one remembers when its film was
-- last looked at.
ALTER TABLE wanted ADD COLUMN quality_rule INTEGER NOT NULL DEFAULT 0 CHECK (quality_rule IN (0, 1));
CREATE INDEX wanted_quality_rule ON wanted (command_id) WHERE quality_rule = 1;
