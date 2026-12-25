-- The saved copy's size and modified time when Lumen wrote it: a later save replaces that copy
-- only while it is still exactly what Lumen wrote (see edit_commands::previous_copies).
ALTER TABLE edits ADD COLUMN saved_size INTEGER;
ALTER TABLE edits ADD COLUMN saved_mtime_ms INTEGER;
