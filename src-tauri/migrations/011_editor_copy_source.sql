-- The source's size and modified time when its copy was saved: a different file that later takes
-- the source's name (a camera reusing IMG_0001) does not inherit that copy (see Db::saved_copy).
ALTER TABLE edit_copies ADD COLUMN source_size INTEGER;
ALTER TABLE edit_copies ADD COLUMN source_mtime_ms INTEGER;
-- Copies saved before this migration: the edit recipe, where there is one, holds the source's
-- size and modified time from when it was edited. Without one the source cannot be checked, so
-- the copy is no longer replaced (the next save makes a new one).
UPDATE edit_copies SET
    source_size = (SELECT size FROM edits WHERE edits.path = edit_copies.path),
    source_mtime_ms = (SELECT modified_ms FROM edits WHERE edits.path = edit_copies.path);
DELETE FROM edit_copies WHERE source_size IS NULL OR source_mtime_ms IS NULL;
