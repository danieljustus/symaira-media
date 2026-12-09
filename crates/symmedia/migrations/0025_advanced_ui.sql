-- Simple or advanced view per account (D76). Display only, never a right: every page stays
-- reachable by its address, only the navigation and optional sections change.
ALTER TABLE account ADD COLUMN advanced_ui INTEGER NOT NULL DEFAULT 0 CHECK (advanced_ui IN (0, 1));
