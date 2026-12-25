-- Where each video was left, for "resume where I stopped". Keyed like the library (lower-cased
-- path) plus the file's size and time, so a replaced file starts from the beginning.
CREATE TABLE playback_positions (
    path_key    TEXT PRIMARY KEY,
    size        INTEGER NOT NULL,
    modified_ms INTEGER NOT NULL,
    position    REAL NOT NULL,
    duration    REAL NOT NULL,
    updated_ms  INTEGER NOT NULL
);
CREATE INDEX playback_positions_updated ON playback_positions (updated_ms);
