-- The copy Lumen last saved of each source, kept apart from its edit recipe: a save without edits
-- (convert, resize, metadata only) has no recipe row, and a reset deletes the recipe, but saving
-- again should still replace that copy while it is untouched (see edit_commands::previous_copies).
CREATE TABLE IF NOT EXISTS edit_copies (
    path           TEXT PRIMARY KEY NOT NULL,
    saved_path     TEXT NOT NULL,
    saved_size     INTEGER NOT NULL,
    saved_mtime_ms INTEGER NOT NULL
);
INSERT OR REPLACE INTO edit_copies (path, saved_path, saved_size, saved_mtime_ms)
    SELECT path, saved_path, saved_size, saved_mtime_ms FROM edits
    WHERE saved_path IS NOT NULL AND saved_size IS NOT NULL AND saved_mtime_ms IS NOT NULL;
