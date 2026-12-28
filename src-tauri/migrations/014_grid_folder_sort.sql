-- Grid: what the user chose to sort each folder by, and nothing else about the folder. Kept apart
-- from view_state, whose rows go when a folder is no longer recent.
CREATE TABLE IF NOT EXISTS folder_sort (
    folder TEXT PRIMARY KEY,
    sort TEXT NOT NULL,
    sort_desc INTEGER NOT NULL
);
INSERT OR IGNORE INTO folder_sort (folder, sort, sort_desc)
    SELECT folder, sort, sort_desc FROM view_state WHERE sort <> 'name' OR sort_desc <> 0;
