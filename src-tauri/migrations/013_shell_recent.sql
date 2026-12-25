-- Windows paths are case-insensitive: one recent entry per folder (the newest spelling wins).
DELETE FROM recent_folders
WHERE EXISTS (
    SELECT 1 FROM recent_folders newer
    WHERE ulower(newer.path) = ulower(recent_folders.path)
      AND newer.last_opened > recent_folders.last_opened
);

-- The start screen and the prune read the newest first.
CREATE INDEX IF NOT EXISTS recent_last_opened ON recent_folders(last_opened);
