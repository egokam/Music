-- Per-track values the user sets in the Properties window and that Apple has
-- no field for (grouping, BPM, equalizer, sort names, custom lyrics...). They
-- stay on this computer. The value is a JSON document keyed by track id.

CREATE TABLE IF NOT EXISTS track_props (
    track_id TEXT PRIMARY KEY,
    json     TEXT NOT NULL
);
