-- Edits are looked up case-insensitively by path (moves, renames, the library cleanup); without
-- this index every lookup scanned the whole table.
CREATE INDEX IF NOT EXISTS edits_path_key ON edits(ulower(path));
