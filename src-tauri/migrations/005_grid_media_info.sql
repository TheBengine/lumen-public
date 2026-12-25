-- Grid: what Lumen learned about a file's contents (picture size, date taken, duration), keyed
-- by path and checked against size and modified time, so it is read once per file version.
CREATE TABLE IF NOT EXISTS media_info (
    path_key    TEXT PRIMARY KEY,
    size        INTEGER NOT NULL,
    modified_ms INTEGER NOT NULL,
    width       INTEGER,
    height      INTEGER,
    taken_ms    INTEGER,
    duration_ms INTEGER
);
