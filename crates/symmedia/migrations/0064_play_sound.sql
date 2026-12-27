-- What the sound of a playback becomes (`flac`, `eac3`, `aac`); empty plays the track as it is.
ALTER TABLE play_session ADD COLUMN sound TEXT;
UPDATE play_session SET sound = 'aac' WHERE mode IN ('audio_transcode', 'video_transcode');
