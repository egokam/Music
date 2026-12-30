-- Core tables for the local library, listening history, favourites and playlists.
-- Apple catalog entities are not mirrored: only what the user actually did with
-- them (history, favourite, playlist membership) is stored locally.

CREATE TABLE IF NOT EXISTS local_tracks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    path          TEXT    NOT NULL UNIQUE,
    content_hash  TEXT,
    title         TEXT    NOT NULL,
    artist        TEXT    NOT NULL,
    album         TEXT    NOT NULL,
    album_artist  TEXT,
    track_number  INTEGER,
    disc_number   INTEGER,
    year          INTEGER,
    genre         TEXT,
    duration_ms   INTEGER,
    codec         TEXT    NOT NULL,
    sample_kind   TEXT    NOT NULL,
    sample_rate   INTEGER NOT NULL,
    channels      INTEGER NOT NULL,
    bitrate       INTEGER,
    size_bytes    INTEGER NOT NULL,
    modified_at   INTEGER NOT NULL,
    added_at      TEXT    NOT NULL DEFAULT (datetime('now')),
    artwork_id    INTEGER
);

CREATE INDEX IF NOT EXISTS idx_local_tracks_artist ON local_tracks(artist);
CREATE INDEX IF NOT EXISTS idx_local_tracks_album ON local_tracks(album, disc_number, track_number);

CREATE TABLE IF NOT EXISTS artworks (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    mime      TEXT NOT NULL,
    width     INTEGER,
    height    INTEGER,
    bytes     BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS library_folders (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    path    TEXT NOT NULL UNIQUE,
    added_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS plays (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_kind TEXT NOT NULL,
    entity_id  TEXT NOT NULL,
    played_at  TEXT NOT NULL DEFAULT (datetime('now')),
    ms_played  INTEGER NOT NULL DEFAULT 0,
    completed  INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_plays_at ON plays(played_at DESC);

CREATE TABLE IF NOT EXISTS favourites (
    entity_kind TEXT NOT NULL,
    entity_id  TEXT NOT NULL,
    added_at   TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (entity_kind, entity_id)
);

CREATE TABLE IF NOT EXISTS playlists (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    description TEXT,
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS playlist_items (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    entity_kind TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    PRIMARY KEY (playlist_id, position)
);

CREATE TABLE IF NOT EXISTS queue_state (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    payload   TEXT NOT NULL,
    position  INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS key_value (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
