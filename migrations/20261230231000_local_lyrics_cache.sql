CREATE TABLE IF NOT EXISTS local_lyrics_cache (
    path TEXT PRIMARY KEY REFERENCES local_tracks(path) ON DELETE CASCADE,
    payload TEXT NOT NULL
);
