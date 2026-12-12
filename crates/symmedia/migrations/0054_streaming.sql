-- Watching while a film downloads (D99). `usenet_part` keeps where each finished article lies
-- in its file (decoded offset and length), so playback can find the article for a byte after a
-- restart; older rows stay NULL. `media_file.stream_download_id` marks the provisional row a
-- streamable download gets at the path its import will use: the folder scan leaves it alone,
-- the import's upsert takes it over and clears the mark.
ALTER TABLE usenet_part ADD COLUMN begin INTEGER;
ALTER TABLE usenet_part ADD COLUMN len INTEGER;
ALTER TABLE media_file ADD COLUMN stream_download_id INTEGER REFERENCES download (id) ON DELETE CASCADE;
CREATE INDEX media_file_stream ON media_file (stream_download_id) WHERE stream_download_id IS NOT NULL;
