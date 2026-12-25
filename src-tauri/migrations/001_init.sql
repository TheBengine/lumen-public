CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS recent_folders (
    path        TEXT PRIMARY KEY NOT NULL,
    last_opened INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS view_state (
    folder        TEXT PRIMARY KEY NOT NULL,
    scroll_offset REAL NOT NULL,
    selected_path TEXT,
    sort          TEXT NOT NULL,
    sort_desc     INTEGER NOT NULL,
    filter        TEXT NOT NULL,
    thumb_size    INTEGER NOT NULL
);
