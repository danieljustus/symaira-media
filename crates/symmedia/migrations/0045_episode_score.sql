-- Score per episode (TVmaze rating average, 0 to 10, CC BY-SA). Series imported before this
-- migration get their episode list fetched once more (`episodes_checked`); every import sets it.
ALTER TABLE episode ADD COLUMN score REAL;
ALTER TABLE title ADD COLUMN episodes_checked INTEGER NOT NULL DEFAULT 0;
