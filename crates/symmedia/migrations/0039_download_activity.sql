-- Download time remaining is an estimate from successive observations, never a deadline.
ALTER TABLE download ADD COLUMN eta_seconds INTEGER;
ALTER TABLE download ADD COLUMN paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1));
