-- Analysis results are keyed by a fingerprint of the audio, not by track id, so a
-- replaced or re-encoded file is re-analysed automatically.

CREATE TABLE IF NOT EXISTS analysis_cache (
    fingerprint TEXT NOT NULL,
    algorithm   TEXT NOT NULL,
    payload     TEXT NOT NULL,
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (fingerprint, algorithm)
);

-- Byte-range / manifest cache for Apple Music, so a replay does not re-resolve.
CREATE TABLE IF NOT EXISTS apple_manifest_cache (
    song_id    TEXT PRIMARY KEY,
    storefront TEXT NOT NULL,
    manifest   TEXT NOT NULL,
    fetched_at TEXT NOT NULL DEFAULT (datetime('now'))
);
