CREATE TABLE IF NOT EXISTS files (
    id               INTEGER PRIMARY KEY,
    path             TEXT NOT NULL,
    path_key         TEXT NOT NULL UNIQUE,
    volume_serial    INTEGER,
    file_index       INTEGER,
    size             INTEGER,
    modified_ms      INTEGER,
    seen_ms          INTEGER NOT NULL,
    missing_since_ms INTEGER
);

CREATE TABLE IF NOT EXISTS ratings (
    file_id  INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    stars    INTEGER NOT NULL DEFAULT 0,
    rejected INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS tags (
    id       INTEGER PRIMARY KEY,
    name     TEXT NOT NULL,
    name_key TEXT NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS file_tags (
    file_id INTEGER REFERENCES files(id) ON DELETE CASCADE,
    tag_id  INTEGER REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (file_id, tag_id)
);

CREATE INDEX IF NOT EXISTS files_identity ON files(volume_serial, file_index);

ALTER TABLE view_state ADD COLUMN rating_filter TEXT NOT NULL DEFAULT 'any';
