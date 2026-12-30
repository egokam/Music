-- Links a local playlist to the Apple Music cloud playlist created from it,
-- so that deleting one of the two deletes the other as well.

ALTER TABLE playlists ADD COLUMN apple_id TEXT;
