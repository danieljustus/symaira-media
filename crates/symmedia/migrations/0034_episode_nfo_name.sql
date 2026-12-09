-- The name of an episode from a Kodi episode NFO next to the file (`<episodedetails><title>`,
-- issue #48). It lives apart from `name` (TVmaze, in the show's original language) so a later
-- import of the episode list never overwrites it, and it is shown whatever its script.
ALTER TABLE episode ADD COLUMN nfo_name TEXT;
