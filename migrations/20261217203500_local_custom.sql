-- Fields the user typed by hand for a local file. A row here also tells the
-- scanner not to overwrite that file's metadata with its tags.

CREATE TABLE IF NOT EXISTS local_custom (
    path     TEXT PRIMARY KEY,
    composer TEXT,
    comment  TEXT,
    cover    TEXT
);
