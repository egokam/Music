-- Persistent registry for clear, offline Apple Music downloads.
-- The quality is JSON so the registry remains provider-neutral while retaining
-- the complete SourceQuality descriptor. NULL means that the rendition has not
-- been resolved yet (or that a failed download never reached that point).

CREATE TABLE IF NOT EXISTS apple_downloads (
    apple_id   TEXT PRIMARY KEY,
    path       TEXT NOT NULL,
    quality    TEXT,
    status     TEXT NOT NULL CHECK (status IN ('pending', 'downloading', 'completed', 'failed')),
    size_bytes INTEGER NOT NULL DEFAULT 0,
    error      TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_apple_downloads_status
    ON apple_downloads(status);
