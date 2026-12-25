CREATE TABLE IF NOT EXISTS edits (
    path        TEXT PRIMARY KEY NOT NULL,
    size        INTEGER NOT NULL,
    modified_ms INTEGER NOT NULL,
    recipe      TEXT NOT NULL,
    updated_ms  INTEGER NOT NULL,
    saved_path  TEXT,
    saved_ms    INTEGER
);
