-- Cached image files extracted from user-imported local audio. Kept separate
-- from local_custom so ordinary library scans do not treat an embedded cover
-- as a user metadata edit.

CREATE TABLE IF NOT EXISTS local_embedded_artwork (
    path      TEXT PRIMARY KEY REFERENCES local_tracks(path) ON DELETE CASCADE,
    cover     TEXT
);
