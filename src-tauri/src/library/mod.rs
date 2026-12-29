//! Ratings, reject flags and tags, stored in the app database (never in files).
//!
//! A `files` row exists only for files that have a rating, a tag or an edit; it is created
//! lazily by the first write and removed again when nothing refers to it any more.

use crate::db::{now_ms, Db};
use crate::edit::output::io_error;
use crate::error::MediaError;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

pub mod file_id;
pub mod folder_search;
pub mod relink_job;
pub mod search;

const MAX_TAG_CHARS: usize = 40;

/// Case-insensitive identity of a path or tag name (Unicode, unlike SQLite NOCASE).
fn key(s: &str) -> String {
    s.to_lowercase()
}

/// The smallest string greater than every string that starts with `prefix` (its last character
/// incremented; `prefix` ends with a separator here, so that is never `char::MAX`).
fn prefix_end(prefix: &str) -> String {
    let mut s = prefix.to_string();
    match s.pop() {
        Some(c) => match char::from_u32(c as u32 + 1) {
            Some(n) => s.push(n),
            None => {
                s.push(c);
                s.push(char::MAX);
            }
        },
        None => s.push(char::MAX),
    }
    s
}

/// What Lumen knows about a file on disk when it writes metadata for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub size: u64,
    pub modified_ms: i64,
    /// (volume serial, file index); `None` when the identity could not be read.
    pub id: Option<(u64, u64)>,
}

/// A file or folder that now lives at `new` (a move or rename by Lumen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathChange {
    pub old: String,
    pub new: String,
    /// A folder: the rows of everything inside it follow.
    pub folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMeta {
    pub stars: u8,
    pub rejected: bool,
    pub tags: Vec<String>,
}

/// Size, modified time and identity of a file as it is on disk now. An unreadable identity is
/// logged and left out (the file then cannot be relinked after an outside move).
pub fn file_stat(path: &std::path::Path) -> Result<FileStat, MediaError> {
    let md = std::fs::metadata(path).map_err(|e| io_error(e, "read", path))?;
    if !md.is_file() {
        return Err(MediaError::Unsupported(format!("{} is not a file", path.display())));
    }
    let id = match file_id::file_id(path) {
        Ok(id) => Some(id),
        Err(e) => {
            eprintln!("lumen: storing {} without its file identity: {e}", path.display());
            None
        }
    };
    Ok(FileStat { size: md.len(), modified_ms: crate::scan::modified_ms(&md), id })
}

/// Trims a tag name and checks it is 1..=40 characters.
pub fn validate_tag(name: &str) -> Result<String, MediaError> {
    let t = name.trim();
    let n = t.chars().count();
    if n == 0 {
        return Err(MediaError::Unsupported("tag: name is empty".into()));
    }
    if n > MAX_TAG_CHARS {
        return Err(MediaError::Unsupported(format!(
            "tag: name is longer than {MAX_TAG_CHARS} characters"
        )));
    }
    Ok(t.to_string())
}

/// Creates or refreshes the `files` row for `path` and returns its id.
fn ensure_file(tx: &Transaction, path: &str, stat: &FileStat, now: i64) -> Result<i64, MediaError> {
    let (volume, index) = match stat.id {
        // SQLite integers are signed; the bits round-trip through the casts.
        Some((v, i)) => (Some(v as i64), Some(i as i64)),
        None => (None, None),
    };
    tx.execute(
        "INSERT INTO files (path, path_key, volume_serial, file_index, size, modified_ms, seen_ms)
         VALUES (?1, ?7, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(path_key) DO UPDATE SET
            path = excluded.path,
            volume_serial = COALESCE(excluded.volume_serial, volume_serial),
            file_index = COALESCE(excluded.file_index, file_index),
            size = excluded.size, modified_ms = excluded.modified_ms,
            seen_ms = excluded.seen_ms, missing_since_ms = NULL",
        params![path, volume, index, stat.size as i64, stat.modified_ms, now, key(path)],
    )?;
    Ok(tx.query_row("SELECT id FROM files WHERE path_key = ?1", [key(path)], |r| r.get(0))?)
}

/// Removes a default `ratings` row, then the `files` row if nothing refers to it.
fn cleanup_file(tx: &Transaction, file_id: i64) -> Result<(), MediaError> {
    tx.execute(
        "DELETE FROM ratings WHERE file_id = ?1 AND stars = 0 AND rejected = 0",
        [file_id],
    )?;
    tx.execute(
        "DELETE FROM files WHERE id = ?1
           AND NOT EXISTS (SELECT 1 FROM ratings WHERE file_id = files.id)
           AND NOT EXISTS (SELECT 1 FROM file_tags WHERE file_id = files.id)
           AND NOT EXISTS (SELECT 1 FROM edits WHERE ulower(path) = files.path_key)",
        [file_id],
    )?;
    Ok(())
}

fn delete_unused_tags(tx: &Transaction) -> Result<(), MediaError> {
    tx.execute(
        "DELETE FROM tags WHERE NOT EXISTS (SELECT 1 FROM file_tags WHERE tag_id = tags.id)",
        [],
    )?;
    Ok(())
}

impl Db {
    /// Metadata for the given paths; paths without a rating, reject flag or tag are omitted.
    pub fn get_meta(&self, paths: &[String]) -> Result<HashMap<String, FileMeta>, MediaError> {
        let mut out = HashMap::new();
        let mut base = self.conn.prepare(
            "SELECT f.id, COALESCE(r.stars, 0), COALESCE(r.rejected, 0)
             FROM files f LEFT JOIN ratings r ON r.file_id = f.id WHERE f.path_key = ?1",
        )?;
        let mut tags = self.conn.prepare(
            "SELECT t.name FROM file_tags ft JOIN tags t ON t.id = ft.tag_id
             WHERE ft.file_id = ?1 ORDER BY t.name_key",
        )?;
        for path in paths {
            let Some((id, stars, rejected)) = base
                .query_row([key(path)], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?)))
                .optional()?
            else {
                continue;
            };
            let names = tags
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            if stars == 0 && !rejected && names.is_empty() {
                continue;
            }
            out.insert(
                path.clone(),
                FileMeta { stars: stars.clamp(0, 5) as u8, rejected, tags: names },
            );
        }
        Ok(out)
    }

    /// Sets the star rating (0..=5) of each file, keeping its reject flag.
    pub fn set_rating(&self, paths: &[(String, FileStat)], stars: u8) -> Result<(), MediaError> {
        if stars > 5 {
            return Err(MediaError::Unsupported(format!("rating: {stars} stars (0-5 allowed)")));
        }
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        for (path, stat) in paths {
            let id = ensure_file(&tx, path, stat, now)?;
            tx.execute(
                "INSERT INTO ratings (file_id, stars, rejected) VALUES (?1, ?2, 0)
                 ON CONFLICT(file_id) DO UPDATE SET stars = excluded.stars",
                params![id, stars],
            )?;
            cleanup_file(&tx, id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Sets the reject flag of each file, keeping its stars.
    pub fn set_rejected(&self, paths: &[(String, FileStat)], rejected: bool) -> Result<(), MediaError> {
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        for (path, stat) in paths {
            let id = ensure_file(&tx, path, stat, now)?;
            tx.execute(
                "INSERT INTO ratings (file_id, stars, rejected) VALUES (?1, 0, ?2)
                 ON CONFLICT(file_id) DO UPDATE SET rejected = excluded.rejected",
                params![id, rejected],
            )?;
            cleanup_file(&tx, id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Tags each file; returns the stored spelling (the first one entered, case-insensitively).
    pub fn add_tag(&self, paths: &[(String, FileStat)], name: &str) -> Result<String, MediaError> {
        let name = validate_tag(name)?;
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        let existing: Option<(i64, String)> = tx
            .query_row("SELECT id, name FROM tags WHERE name_key = ?1", [key(&name)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let (tag_id, stored) = match existing {
            Some(t) => t,
            None => {
                tx.execute("INSERT INTO tags (name, name_key) VALUES (?1, ?2)", params![name, key(&name)])?;
                (tx.last_insert_rowid(), name)
            }
        };
        for (path, stat) in paths {
            let id = ensure_file(&tx, path, stat, now)?;
            tx.execute(
                "INSERT OR IGNORE INTO file_tags (file_id, tag_id) VALUES (?1, ?2)",
                params![id, tag_id],
            )?;
        }
        delete_unused_tags(&tx)?;
        tx.commit()?;
        Ok(stored)
    }

    pub fn remove_tag(&self, paths: &[String], name: &str) -> Result<(), MediaError> {
        let tx = self.conn.unchecked_transaction()?;
        for path in paths {
            let file_id: Option<i64> = tx
                .query_row("SELECT id FROM files WHERE path_key = ?1", [key(path)], |r| r.get(0))
                .optional()?;
            let Some(file_id) = file_id else { continue };
            tx.execute(
                "DELETE FROM file_tags WHERE file_id = ?1
                   AND tag_id IN (SELECT id FROM tags WHERE name_key = ?2)",
                params![file_id, key(name.trim())],
            )?;
            cleanup_file(&tx, file_id)?;
        }
        delete_unused_tags(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Every tag in use with its number of files: most used first, then by name.
    pub fn all_tags(&self) -> Result<Vec<(String, u32)>, MediaError> {
        let mut stmt = self.conn.prepare(
            "SELECT t.name, COUNT(*) AS n FROM tags t JOIN file_tags ft ON ft.tag_id = t.id
             GROUP BY t.id ORDER BY n DESC, t.name_key",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The tags of the files directly in `folder` (not missing), with how many of them carry
    /// each: most used first, then by name. One range read on the path index.
    pub fn folder_tags(&self, folder: &str) -> Result<Vec<(String, u32)>, MediaError> {
        let prefix = key(&format!("{}\\", folder.trim_end_matches(['\\', '/'])));
        let mut stmt = self.conn.prepare(
            "SELECT f.path_key, t.name, t.name_key FROM files f
             JOIN file_tags ft ON ft.file_id = f.id JOIN tags t ON t.id = ft.tag_id
             WHERE f.path_key >= ?1 AND f.path_key < ?2 AND f.missing_since_ms IS NULL",
        )?;
        let rows = stmt.query_map(params![prefix, prefix_end(&prefix)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let mut counts: HashMap<String, (String, u32)> = HashMap::new();
        for row in rows {
            let (path_key, name, name_key) = row?;
            if path_key[prefix.len()..].contains(['\\', '/']) {
                continue; // a subfolder's file
            }
            counts.entry(name_key).or_insert((name, 0)).1 += 1;
        }
        let mut out: Vec<(String, String, u32)> = counts.into_iter().map(|(k, (name, n))| (k, name, n)).collect();
        out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        Ok(out.into_iter().map(|(_, name, n)| (name, n)).collect())
    }

    /// The path keys (lower-cased paths) of those `paths` that have a `files` row, in one query.
    pub fn paths_with_rows(&self, paths: &[String]) -> Result<HashSet<String>, MediaError> {
        let keys: Vec<String> = paths.iter().map(|p| key(p)).collect();
        let json = serde_json::to_string(&keys).map_err(|e| MediaError::Io(format!("database: {e}")))?;
        let mut stmt = self
            .conn
            .prepare("SELECT f.path_key FROM json_each(?1) j JOIN files f ON f.path_key = j.value")?;
        let rows = stmt.query_map([json], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<HashSet<_>, _>>()?)
    }

    /// The distinct `(size, modified_ms)` of rows that have a file identity: the only files
    /// [`Db::relink`] can ever match, so only listed files with one of these need their identity read.
    pub fn identity_stamps(&self) -> Result<HashSet<(i64, i64)>, MediaError> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT size, modified_ms FROM files
             WHERE volume_serial IS NOT NULL AND file_index IS NOT NULL
               AND size IS NOT NULL AND modified_ms IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<Result<HashSet<_>, _>>()?)
    }

    /// Follows a path change (rename or move) in `files`, `edits` and `edit_copies` (the copy saved
    /// of it stays its copy), in one transaction. A stale row already sitting at the new path is
    /// replaced.
    pub fn path_changed(&self, old: &str, new: &str) -> Result<(), MediaError> {
        self.paths_changed(&[PathChange { old: old.to_string(), new: new.to_string(), folder: false }])
    }

    /// Follows many path changes in one transaction (one commit for a whole batch). A folder's
    /// change moves the rows of everything inside it; stale rows at a destination are replaced.
    pub fn paths_changed(&self, changes: &[PathChange]) -> Result<(), MediaError> {
        if changes.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut del_files = tx.prepare_cached("DELETE FROM files WHERE path_key = ?1")?;
            let mut del_edits = tx.prepare_cached("DELETE FROM edits WHERE ulower(path) = ?1")?;
            let mut up_files = tx.prepare_cached("UPDATE files SET path = ?2, path_key = ?3 WHERE path_key = ?1")?;
            let mut up_edits = tx.prepare_cached("UPDATE edits SET path = ?2 WHERE ulower(path) = ?1")?;
            // The copy saved of a source stays its copy.
            let mut del_copies = tx.prepare_cached("DELETE FROM edit_copies WHERE ulower(path) = ?1")?;
            let mut up_copies = tx.prepare_cached("UPDATE edit_copies SET path = ?2 WHERE ulower(path) = ?1")?;
            // Everything under a folder: keys from `<old>\` up to (not including) `<old>]`
            // (']' follows '\' in byte order), so the path_key index serves the range.
            let mut del_files_under = tx.prepare_cached("DELETE FROM files WHERE path_key >= ?1 AND path_key < ?2")?;
            let mut del_edits_under =
                tx.prepare_cached("DELETE FROM edits WHERE ulower(path) >= ?1 AND ulower(path) < ?2")?;
            let mut up_files_under = tx.prepare_cached(
                "UPDATE files SET path = ?3 || substr(path, ?4), path_key = ?5 || substr(path_key, ?6)
                 WHERE path_key >= ?1 AND path_key < ?2",
            )?;
            let mut up_edits_under = tx.prepare_cached(
                "UPDATE edits SET path = ?3 || substr(path, ?4) WHERE ulower(path) >= ?1 AND ulower(path) < ?2",
            )?;
            let mut del_copies_under =
                tx.prepare_cached("DELETE FROM edit_copies WHERE ulower(path) >= ?1 AND ulower(path) < ?2")?;
            let mut up_copies_under = tx.prepare_cached(
                "UPDATE edit_copies SET path = ?3 || substr(path, ?4) WHERE ulower(path) >= ?1 AND ulower(path) < ?2",
            )?;
            // What a folder is sorted by goes with it.
            let mut up_sort = tx.prepare_cached("UPDATE OR REPLACE folder_sort SET folder = ?2 WHERE ulower(folder) = ?1")?;
            let mut up_sorts_under = tx.prepare_cached(
                "UPDATE OR REPLACE folder_sort SET folder = ?3 || substr(folder, ?4)
                 WHERE ulower(folder) >= ?1 AND ulower(folder) < ?2",
            )?;
            for c in changes {
                let (old_key, new_key) = (key(&c.old), key(&c.new));
                if c.folder {
                    up_sort.execute(params![old_key, c.new])?;
                    let (old_lo, old_hi) = (format!("{old_key}\\"), format!("{old_key}]"));
                    let (new_lo, new_hi) = (format!("{new_key}\\"), format!("{new_key}]"));
                    if new_key != old_key {
                        del_files_under.execute(params![new_lo, new_hi])?;
                        del_edits_under.execute(params![new_lo, new_hi])?;
                        del_copies_under.execute(params![new_lo, new_hi])?;
                    }
                    // substr is 1-based and counts characters: the rest starts after `<old>\`.
                    let path_rest = c.old.chars().count() as i64 + 2;
                    let key_rest = old_key.chars().count() as i64 + 2;
                    let new_path = format!("{}\\", c.new);
                    up_files_under.execute(params![old_lo, old_hi, new_path, path_rest, new_lo, key_rest])?;
                    up_edits_under.execute(params![old_lo, old_hi, &new_path, path_rest])?;
                    up_copies_under.execute(params![old_lo, old_hi, &new_path, path_rest])?;
                    up_sorts_under.execute(params![old_lo, old_hi, new_path, path_rest])?;
                } else {
                    if new_key != old_key {
                        // Whatever the destination had is stale: the moved file replaces it.
                        del_files.execute([&new_key])?;
                        del_edits.execute([&new_key])?;
                        del_copies.execute([&new_key])?;
                    }
                    up_files.execute(params![old_key, c.new, new_key])?;
                    up_edits.execute(params![old_key, c.new])?;
                    up_copies.execute(params![old_key, c.new])?;
                }
            }
        }
        delete_unused_tags(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Follows files renamed or moved outside Lumen. `candidates` are listed files that have no
    /// `files` row; each one with a readable identity that matches a row whose old path no longer
    /// exists, and whose size and modified time equal the row's, takes over that row. (A move keeps
    /// size and mtime; FAT/exFAT can reuse an index for an unrelated new file.) A candidate that
    /// fails is logged and skipped; the successful `(old, new)` moves are returned.
    pub fn relink(
        &self,
        candidates: &[(String, FileStat)],
        exists: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, String)>, MediaError> {
        let mut lookup = self.conn.prepare(
            "SELECT path, size, modified_ms FROM files WHERE volume_serial = ?1 AND file_index = ?2 ORDER BY id",
        )?;
        let mut has_row = self.conn.prepare("SELECT 1 FROM files WHERE path_key = ?1")?;
        let mut moves = Vec::new();
        for (new_path, stat) in candidates {
            let Some((volume, index)) = stat.id else { continue };
            let attempt = (|| -> Result<Option<String>, MediaError> {
                if has_row.exists([key(new_path)])? {
                    return Ok(None);
                }
                // Same cast as `ensure_file`: the bits round-trip through i64.
                let rows = lookup
                    .query_map(params![volume as i64, index as i64], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                if rows.len() > 1 {
                    eprintln!("lumen: {} library rows share file identity ({volume}, {index})", rows.len());
                }
                // A row whose path still exists is a hard link or a copy, not a move.
                for (old, size, modified_ms) in rows.into_iter().filter(|(p, _, _)| !exists(p)) {
                    if size == stat.size as i64 && modified_ms == stat.modified_ms {
                        self.path_changed(&old, new_path)?;
                        return Ok(Some(old));
                    }
                    eprintln!("lumen: not relinking {old} to {new_path}: same file identity but size or modified time differs");
                }
                Ok(None)
            })();
            match attempt {
                Ok(Some(old)) => moves.push((old, new_path.clone())),
                Ok(None) => {}
                Err(e) => eprintln!("lumen: relink of {new_path} failed: {e}"),
            }
        }
        Ok(moves)
    }

    /// Called after scanning `folder`: known files directly inside it that are not in `present`
    /// get `missing_since_ms = now_ms` (if not already set); present ones are cleared. `present` is
    /// a snapshot, so a row not in it is first checked with `exists` (a file renamed or pasted
    /// into the folder since the scan is not missing); such rows are few.
    pub fn mark_missing(
        &self,
        folder: &str,
        present: &[String],
        now_ms: i64,
        exists: impl Fn(&str) -> bool,
    ) -> Result<(), MediaError> {
        let prefix = key(&format!("{}\\", folder.trim_end_matches(['\\', '/'])));
        let present: HashSet<String> = present.iter().map(|p| key(p)).collect();
        let tx = self.conn.unchecked_transaction()?;
        let rows: Vec<(i64, String, String, Option<i64>)> = {
            // A range on the unique path_key index (binary collation): every key starting with
            // `prefix` is >= prefix and < prefix_end, so only this folder's rows are read.
            let mut stmt = tx.prepare(
                "SELECT id, path_key, path, missing_since_ms FROM files WHERE path_key >= ?1 AND path_key < ?2",
            )?;
            let mapped = stmt.query_map(params![prefix, prefix_end(&prefix)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };
        for (id, path_key, path, since) in rows {
            // Direct children only.
            if path_key[prefix.len()..].contains(['\\', '/']) {
                continue;
            }
            let here = present.contains(&path_key) || exists(&path);
            match (here, since) {
                (true, Some(_)) => {
                    tx.execute("UPDATE files SET missing_since_ms = NULL WHERE id = ?1", [id])?;
                }
                (false, None) => {
                    tx.execute("UPDATE files SET missing_since_ms = ?2 WHERE id = ?1", params![id, now_ms])?;
                }
                _ => {}
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes rows that went missing before `older_than_ms` (cascading ratings and tags).
    pub fn prune_missing(&self, older_than_ms: i64) -> Result<usize, MediaError> {
        let tx = self.conn.unchecked_transaction()?;
        let n = tx.execute(
            "DELETE FROM files WHERE missing_since_ms IS NOT NULL AND missing_since_ms < ?1",
            [older_than_ms],
        )?;
        delete_unused_tags(&tx)?;
        tx.commit()?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Filter, RatingFilter, SortKey, ViewState};
    use crate::edit::recipe::Recipe;
    use rusqlite::Connection;
    use std::path::Path;

    fn stat(n: u64) -> FileStat {
        FileStat { size: 100 + n, modified_ms: 1_000 + n as i64, id: Some((7, n)) }
    }

    fn one(path: &str) -> Vec<(String, FileStat)> {
        vec![(path.to_string(), stat(1))]
    }

    fn count(db: &Db, table: &str) -> i64 {
        db.conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn fs(volume: u64, index: u64) -> FileStat {
        FileStat { size: 1, modified_ms: 2, id: Some((volume, index)) }
    }

    fn rated_with_id(db: &Db, path: &str, id: (u64, u64), stars: u8) {
        let s = FileStat { size: 1, modified_ms: 2, id: Some(id) };
        db.set_rating(&[(path.to_string(), s)], stars).unwrap();
    }

    #[test]
    fn paths_with_rows_one_query_case_insensitive() {
        let db = Db::open_in_memory().unwrap();
        db.set_rating(&one("C:\\p\\\u{d8}.jpg"), 3).unwrap();
        let got = db
            .paths_with_rows(&["c:\\P\\\u{f8}.JPG".to_string(), "C:\\p\\none.jpg".to_string()])
            .unwrap();
        assert_eq!(got, HashSet::from(["c:\\p\\\u{f8}.jpg".to_string()]));
        assert!(db.paths_with_rows(&[]).unwrap().is_empty());
    }

    #[test]
    fn relink_follows_explorer_rename() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.jpg"), dir.path().join("b.jpg"));
        std::fs::write(&a, b"x").unwrap();
        let (a_s, b_s) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        let id = file_id::file_id(&a).unwrap();
        let db = Db::open_in_memory().unwrap();
        rated_with_id(&db, &a_s, id, 4);
        db.save_edit(&a_s, 1, 2, &Recipe { rotate: 90, ..Recipe::default() }).unwrap();
        std::fs::rename(&a, &b).unwrap();
        let id_b = file_id::file_id(&b).unwrap();
        let moves = db.relink(&[(b_s.clone(), FileStat { size: 1, modified_ms: 2, id: Some(id_b) })], |p| Path::new(p).exists()).unwrap();
        assert_eq!(moves, vec![(a_s.clone(), b_s.clone())]);
        assert_eq!(db.get_meta(std::slice::from_ref(&b_s)).unwrap()[&b_s].stars, 4);
        assert!(db.get_meta(&[a_s]).unwrap().is_empty());
        let (edits, _) = db.get_edits(&[(b_s.clone(), 1, 2)]).unwrap();
        assert!(edits.contains_key(&b_s));
        assert_eq!(count(&db, "edits"), 1);
    }

    #[test]
    fn relink_ignores_when_old_path_still_exists() {
        let db = Db::open_in_memory().unwrap();
        rated_with_id(&db, "C:\\p\\a.jpg", (7, 9), 3);
        let moves = db.relink(&[("C:\\p\\copy.jpg".into(), fs(7, 9))], |_| true).unwrap();
        assert!(moves.is_empty());
        assert_eq!(db.get_meta(&["C:\\p\\a.jpg".to_string()]).unwrap().len(), 1);
        assert!(db.get_meta(&["C:\\p\\copy.jpg".to_string()]).unwrap().is_empty());
    }

    #[test]
    fn relink_skips_candidates_with_row_and_prefers_missing_duplicate() {
        let db = Db::open_in_memory().unwrap();
        rated_with_id(&db, "C:\\p\\gone.jpg", (7, 9), 2);
        rated_with_id(&db, "C:\\p\\here.jpg", (7, 9), 5);
        // A candidate that already has a row is left alone.
        assert!(db.relink(&[("C:\\p\\here.jpg".into(), fs(7, 9))], |_| false).unwrap().is_empty());
        // Of two rows sharing the identity, the one whose path is gone is taken.
        let moves = db
            .relink(&[("C:\\p\\new.jpg".into(), fs(7, 9))], |p| p.ends_with("here.jpg"))
            .unwrap();
        assert_eq!(moves, vec![("C:\\p\\gone.jpg".to_string(), "C:\\p\\new.jpg".to_string())]);
        assert_eq!(db.get_meta(&["C:\\p\\here.jpg".to_string()]).unwrap().len(), 1);
    }

    #[test]
    fn relink_requires_matching_size_and_mtime() {
        let db = Db::open_in_memory().unwrap();
        rated_with_id(&db, "C:\\p\\old.jpg", (7, 9), 3);
        let gone = |_: &str| false;
        let reused = FileStat { size: 99, modified_ms: 2, id: Some((7, 9)) };
        assert!(db.relink(&[("C:\\p\\n1.jpg".into(), reused)], gone).unwrap().is_empty());
        let touched = FileStat { size: 1, modified_ms: 3, id: Some((7, 9)) };
        assert!(db.relink(&[("C:\\p\\n2.jpg".into(), touched)], gone).unwrap().is_empty());
        let unknown = FileStat { size: 1, modified_ms: 2, id: None };
        assert!(db.relink(&[("C:\\p\\n3.jpg".into(), unknown)], gone).unwrap().is_empty());
        assert_eq!(db.get_meta(&["C:\\p\\old.jpg".to_string()]).unwrap().len(), 1);
        assert_eq!(db.relink(&[("C:\\p\\n4.jpg".into(), fs(7, 9))], gone).unwrap().len(), 1);
    }

    #[test]
    fn relink_failure_keeps_other_moves() {
        let db = Db::open_in_memory().unwrap();
        rated_with_id(&db, "C:\\p\\a.jpg", (7, 1), 1);
        rated_with_id(&db, "C:\\p\\b.jpg", (7, 2), 2);
        rated_with_id(&db, "C:\\p\\c.jpg", (7, 3), 3);
        db.conn
            .execute_batch(
                "CREATE TRIGGER fail_b BEFORE UPDATE ON files WHEN NEW.path_key = 'c:\\p\\b2.jpg'
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        let cands = [
            ("C:\\p\\a2.jpg".to_string(), fs(7, 1)),
            ("C:\\p\\b2.jpg".to_string(), fs(7, 2)),
            ("C:\\p\\c2.jpg".to_string(), fs(7, 3)),
        ];
        let moves = db.relink(&cands, |_| false).unwrap();
        assert_eq!(moves.len(), 2);
        let m = db
            .get_meta(&["C:\\p\\a2.jpg".to_string(), "C:\\p\\b.jpg".to_string(), "C:\\p\\c2.jpg".to_string()])
            .unwrap();
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn migration_003_on_piece2_db() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lumen.db");
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(include_str!("../../migrations/001_init.sql")).unwrap();
            c.execute_batch(include_str!("../../migrations/002_edits.sql")).unwrap();
            c.execute_batch("PRAGMA user_version = 2").unwrap();
            c.execute(
                "INSERT INTO edits (path, size, modified_ms, recipe, updated_ms) VALUES ('a.jpg', 1, 2, '{}', 3)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO view_state VALUES ('C:\\x', 0.0, NULL, 'name', 0, 'all', 1)",
                [],
            )
            .unwrap();
        }
        let db = Db::open(&p).unwrap();
        let v: i64 = db.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        // Every later migration ran (003 and whatever came after it).
        assert_eq!(v as usize, crate::db::MIGRATIONS.len());
        assert_eq!(count(&db, "edits"), 1);
        let vs = db.view_state("C:\\x").unwrap().unwrap();
        assert_eq!(vs.rating_filter, RatingFilter::Any);
        let fk: i64 = db.conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1);
    }

    #[test]
    fn rating_roundtrip_and_clear() {
        let db = Db::open_in_memory().unwrap();
        let a = "C:\\p\\a.jpg".to_string();
        db.set_rating(&one(&a), 4).unwrap();
        let m = db.get_meta(&[a.clone(), "C:\\p\\none.jpg".into()]).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[&a], FileMeta { stars: 4, rejected: false, tags: vec![] });
        // Independent flags.
        db.set_rejected(&one(&a), true).unwrap();
        let m = db.get_meta(std::slice::from_ref(&a)).unwrap();
        assert_eq!((m[&a].stars, m[&a].rejected), (4, true));
        db.set_rating(&one(&a), 0).unwrap();
        db.set_rejected(&one(&a), false).unwrap();
        assert!(db.get_meta(std::slice::from_ref(&a)).unwrap().is_empty());
        assert_eq!(count(&db, "ratings"), 0);
        assert_eq!(count(&db, "files"), 0);
        assert!(matches!(db.set_rating(&one(&a), 6), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn writes_set_seen_ms_and_accept_missing_identity() {
        let db = Db::open_in_memory().unwrap();
        let s = FileStat { size: 1, modified_ms: 2, id: None };
        db.set_rating(&[("C:\\a.jpg".into(), s)], 2).unwrap();
        let (seen, vol): (i64, Option<i64>) = db
            .conn
            .query_row("SELECT seen_ms, volume_serial FROM files", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert!(seen > 0);
        assert_eq!(vol, None);
    }

    #[test]
    fn folder_tags_count_only_the_folders_own_files() {
        let db = Db::open_in_memory().unwrap();
        db.add_tag(&one(r"C:\p\a.jpg"), "Ferie").unwrap();
        db.add_tag(&one(r"C:\p\b.jpg"), "ferie").unwrap();
        db.add_tag(&one(r"C:\p\b.jpg"), "Aarhus").unwrap();
        db.add_tag(&one(r"C:\p\sub\c.jpg"), "Sub").unwrap();
        db.add_tag(&one(r"C:\px\d.jpg"), "Other").unwrap();
        assert_eq!(db.folder_tags(r"C:\P\").unwrap(), vec![("Ferie".to_string(), 2), ("Aarhus".to_string(), 1)]);
        // b.jpg is gone: its tags no longer count.
        db.mark_missing(r"C:\p", &[r"C:\p\a.jpg".to_string()], 5, |_| false).unwrap();
        assert_eq!(db.folder_tags(r"C:\p").unwrap(), vec![("Ferie".to_string(), 1)]);
        assert!(db.folder_tags(r"D:\").unwrap().is_empty());
    }

    #[test]
    fn tags_case_insensitive_unique() {
        let db = Db::open_in_memory().unwrap();
        let a = "C:\\p\\a.jpg".to_string();
        let b = "C:\\p\\b.jpg".to_string();
        assert_eq!(db.add_tag(&one(&a), "Ferie").unwrap(), "Ferie");
        assert_eq!(db.add_tag(&[(b.clone(), stat(2))], " ferie ").unwrap(), "Ferie");
        assert_eq!(count(&db, "tags"), 1);
        assert_eq!(db.all_tags().unwrap(), vec![("Ferie".to_string(), 2)]);
        assert_eq!(db.get_meta(std::slice::from_ref(&b)).unwrap()[&b].tags, vec!["Ferie"]);
        db.remove_tag(std::slice::from_ref(&a), "FERIE").unwrap();
        assert!(db.get_meta(std::slice::from_ref(&a)).unwrap().is_empty());
        assert_eq!(db.all_tags().unwrap(), vec![("Ferie".to_string(), 1)]);
        db.remove_tag(&[b], "ferie").unwrap();
        assert!(db.all_tags().unwrap().is_empty());
        assert_eq!((count(&db, "files"), count(&db, "tags")), (0, 0));
        assert!(db.add_tag(&one(&a), "  ").is_err());
    }

    #[test]
    fn validate_tag_rules() {
        assert_eq!(validate_tag("  a  ").unwrap(), "a");
        assert!(validate_tag("").is_err());
        assert!(validate_tag("   ").is_err());
        assert!(validate_tag(&"x".repeat(41)).is_err());
        assert_eq!(validate_tag(&"x".repeat(40)).unwrap().len(), 40);
        assert_eq!(validate_tag(&"\u{e6}".repeat(40)).unwrap().chars().count(), 40);
    }

    #[test]
    fn path_changed_moves_rating_tags_and_edit() {
        let db = Db::open_in_memory().unwrap();
        let (a, b) = ("C:\\p\\a.jpg".to_string(), "C:\\q\\b.jpg".to_string());
        db.set_rating(&one(&a), 3).unwrap();
        db.add_tag(&one(&a), "x").unwrap();
        let r = Recipe { rotate: 90, ..Recipe::default() };
        db.save_edit(&a, 101, 1_001, &r).unwrap();
        db.path_changed(&a, &b).unwrap();
        let m = db.get_meta(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!((m[&b].stars, m[&b].tags.clone()), (3, vec!["x".to_string()]));
        let (edits, _) = db.get_edits(&[(a, 101, 1_001), (b, 101, 1_001)]).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits.contains_key("C:\\q\\b.jpg"));
        // No rows: no-op. Case-only rename keeps the row.
        db.path_changed("C:\\nope", "C:\\nope2").unwrap();
        db.path_changed("C:\\q\\b.jpg", "C:\\q\\B.JPG").unwrap();
        assert_eq!(db.get_meta(&["C:\\q\\B.JPG".into()]).unwrap().len(), 1);
        assert_eq!(count(&db, "files"), 1);
    }

    #[test]
    fn non_ascii_tags_are_case_insensitive() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.add_tag(&one("C:\\a.jpg"), "\u{d8}rsted").unwrap(), "\u{d8}rsted");
        assert_eq!(db.add_tag(&one("C:\\b.jpg"), "\u{f8}rsted").unwrap(), "\u{d8}rsted");
        assert_eq!(db.all_tags().unwrap(), vec![("\u{d8}rsted".to_string(), 2)]);
        // Same file under differently cased non-ASCII paths is one row.
        db.set_rating(&one("C:\\\u{d8}rn.jpg"), 1).unwrap();
        db.set_rating(&one("C:\\\u{f8}rn.jpg"), 2).unwrap();
        assert_eq!(count(&db, "files"), 3);
        db.remove_tag(&["C:\\A.JPG".to_string()], "\u{f8}RSTED").unwrap();
        assert_eq!(db.all_tags().unwrap(), vec![("\u{d8}rsted".to_string(), 1)]);
    }

    #[test]
    fn path_changed_with_differently_cased_old_moves_both_tables() {
        let db = Db::open_in_memory().unwrap();
        let stored = "C:\\\u{d8}rn\\a.jpg";
        db.set_rating(&one(stored), 5).unwrap();
        db.save_edit(stored, 101, 1_001, &Recipe { rotate: 90, ..Recipe::default() }).unwrap();
        db.path_changed("C:\\\u{f8}RN\\A.JPG", "C:\\\u{d8}rn\\b.jpg").unwrap();
        assert!(db.get_meta(&[stored.to_string()]).unwrap().is_empty());
        assert_eq!(db.get_meta(&["C:\\\u{f8}rn\\B.jpg".to_string()]).unwrap().len(), 1);
        let paths: Vec<String> = db
            .conn
            .prepare("SELECT path FROM edits")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(paths, vec!["C:\\\u{d8}rn\\b.jpg".to_string()]);
    }

    #[test]
    fn path_changed_clears_stale_destination() {
        let r = Recipe { rotate: 90, ..Recipe::default() };
        // Old has only an edit row.
        let db = Db::open_in_memory().unwrap();
        db.set_rating(&one("C:\\dest.jpg"), 4).unwrap();
        db.add_tag(&one("C:\\dest.jpg"), "stale").unwrap();
        db.save_edit("C:\\old.jpg", 1, 1, &r).unwrap();
        db.path_changed("C:\\old.jpg", "C:\\dest.jpg").unwrap();
        assert!(db.get_meta(&["C:\\dest.jpg".to_string()]).unwrap().is_empty());
        assert_eq!(count(&db, "edits"), 1);
        assert_eq!(count(&db, "files"), 0);
        assert!(db.all_tags().unwrap().is_empty());
        // Old has only a files row; destination has a stale rating and edit.
        let db = Db::open_in_memory().unwrap();
        db.set_rating(&one("C:\\dest.jpg"), 4).unwrap();
        db.save_edit("C:\\dest.jpg", 1, 1, &r).unwrap();
        db.set_rating(&one("C:\\old.jpg"), 2).unwrap();
        db.path_changed("C:\\old.jpg", "C:\\dest.jpg").unwrap();
        let m = db.get_meta(&["C:\\dest.jpg".to_string()]).unwrap();
        assert_eq!(m["C:\\dest.jpg"].stars, 2);
        assert_eq!((count(&db, "files"), count(&db, "edits")), (1, 0));
    }

    #[test]
    fn path_changed_moves_the_saved_copy_and_clears_a_stale_one() {
        use crate::db::CopyStamp;
        let db = Db::open_in_memory().unwrap();
        let stamp = Some(CopyStamp { source: (5, 6), copy: (7, 8) });
        db.mark_saved_copy("C:\\p\\a.jpg", "C:\\p\\R\\a.jpg", stamp).unwrap();
        db.mark_saved_copy("C:\\p\\b.jpg", "C:\\p\\R\\b.jpg", stamp).unwrap();
        // Renamed (old given in another case) onto b.jpg: b.jpg's own record was stale.
        db.path_changed("C:\\P\\A.JPG", "C:\\p\\b.jpg").unwrap();
        assert_eq!(db.saved_copy("C:\\p\\a.jpg", (5, 6)).unwrap(), None, "a later a.jpg does not inherit it");
        assert_eq!(db.saved_copy("C:\\p\\b.jpg", (5, 6)).unwrap(), Some(("C:\\p\\R\\a.jpg".to_string(), 7, 8)));
        assert_eq!(count(&db, "edit_copies"), 1);
        // A case-only rename keeps it.
        db.path_changed("C:\\p\\b.jpg", "C:\\p\\B.JPG").unwrap();
        assert_eq!(db.saved_copy("C:\\p\\B.JPG", (5, 6)).unwrap(), Some(("C:\\p\\R\\a.jpg".to_string(), 7, 8)));
        // Moving a file without a record onto it clears it.
        db.path_changed("C:\\p\\c.jpg", "C:\\p\\b.jpg").unwrap();
        assert_eq!(count(&db, "edit_copies"), 0);
    }

    #[test]
    fn path_changed_clears_destination_when_old_has_no_rows() {
        let db = Db::open_in_memory().unwrap();
        let dest = "C:\\dest.jpg".to_string();
        db.set_rating(&one(&dest), 3).unwrap();
        db.add_tag(&one(&dest), "stale").unwrap();
        db.save_edit(&dest, 1, 1, &Recipe { rotate: 90, ..Recipe::default() }).unwrap();
        db.path_changed("C:\\plain.jpg", &dest).unwrap();
        assert!(db.get_meta(&[dest]).unwrap().is_empty());
        assert_eq!((count(&db, "files"), count(&db, "edits"), count(&db, "tags")), (0, 0, 0));
    }

    #[test]
    fn paths_changed_moves_files_and_whole_folders_in_one_go() {
        let db = Db::open_in_memory().unwrap();
        db.set_rating(&one("C:\\a\\x.jpg"), 1).unwrap();
        db.set_rating(&one("C:\\Album\\y.jpg"), 4).unwrap();
        db.add_tag(&one("C:\\Album\\sub\\z.jpg"), "deep").unwrap();
        db.set_rating(&one("C:\\Album2\\other.jpg"), 2).unwrap();
        db.save_edit("C:\\Album\\y.jpg", 1, 1, &Recipe { rotate: 90, ..Recipe::default() }).unwrap();
        // A stale row already where the folder goes.
        db.set_rating(&one("D:\\New\\Album\\y.jpg"), 5).unwrap();
        let change = |old: &str, new: &str, folder| PathChange { old: old.into(), new: new.into(), folder };
        db.paths_changed(&[change("C:\\a\\x.jpg", "C:\\b\\x.jpg", false), change("c:\\album", "D:\\New\\Album", true)])
            .unwrap();
        let meta = db
            .get_meta(&[
                "C:\\b\\x.jpg".into(),
                "D:\\New\\Album\\y.jpg".into(),
                "D:\\New\\Album\\sub\\z.jpg".into(),
                "C:\\Album2\\other.jpg".into(),
                "C:\\Album\\y.jpg".into(),
            ])
            .unwrap();
        assert_eq!(meta["C:\\b\\x.jpg"].stars, 1);
        assert_eq!(meta["D:\\New\\Album\\y.jpg"].stars, 4, "the moved row wins over the stale one");
        assert_eq!(meta["D:\\New\\Album\\sub\\z.jpg"].tags, ["deep"]);
        assert_eq!(meta["C:\\Album2\\other.jpg"].stars, 2, "a sibling with the same prefix is untouched");
        assert!(!meta.contains_key("C:\\Album\\y.jpg"));
        let path: String = db.conn.query_row("SELECT path FROM edits", [], |r| r.get(0)).unwrap();
        assert_eq!(path, "D:\\New\\Album\\y.jpg");
        let stored: String =
            db.conn.query_row("SELECT path FROM files WHERE path_key = ?1", ["d:\\new\\album\\sub\\z.jpg"], |r| r.get(0)).unwrap();
        assert_eq!(stored, "D:\\New\\Album\\sub\\z.jpg");
        db.paths_changed(&[]).unwrap();
    }

    #[test]
    fn edits_lookups_use_the_path_index() {
        let db = Db::open_in_memory().unwrap();
        let plan: String = db
            .conn
            .query_row("EXPLAIN QUERY PLAN SELECT 1 FROM edits WHERE ulower(path) = 'x'", [], |r| r.get(3))
            .unwrap();
        assert!(plan.contains("edits_path_key"), "{plan}");
    }

    #[test]
    fn mark_missing_non_ascii_folder_other_case() {
        let db = Db::open_in_memory().unwrap();
        db.set_rating(&one("C:\\\u{d8}rn\\a.jpg"), 2).unwrap();
        db.mark_missing("c:\\\u{f8}RN", &[], 5, |_| false).unwrap();
        let since: Option<i64> =
            db.conn.query_row("SELECT missing_since_ms FROM files", [], |r| r.get(0)).unwrap();
        assert_eq!(since, Some(5));
        db.mark_missing("C:\\\u{d8}RN\\", &["c:\\\u{f8}rn\\A.JPG".to_string()], 9, |_| false).unwrap();
        let since: Option<i64> =
            db.conn.query_row("SELECT missing_since_ms FROM files", [], |r| r.get(0)).unwrap();
        assert_eq!(since, None);
    }

    #[test]
    fn mark_missing_reads_only_the_folder_through_the_index() {
        assert_eq!(prefix_end("c:\\p\\"), "c:\\p]");
        let db = Db::open_in_memory().unwrap();
        // Neighbours that sort right next to the folder's keys must stay untouched.
        for p in ["C:\\p\\a.jpg", "C:\\p]x.jpg", "C:\\p.jpg", "C:\\pa\\b.jpg", "C:\\p\\sub\\c.jpg"] {
            db.set_rating(&one(p), 1).unwrap();
        }
        db.mark_missing("C:\\p", &[], 3, |_| false).unwrap();
        let marked: Vec<String> = db
            .conn
            .prepare("SELECT path FROM files WHERE missing_since_ms IS NOT NULL")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(marked, ["C:\\p\\a.jpg"]);
        let plan: String = db
            .conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT id FROM files WHERE path_key >= ?1 AND path_key < ?2",
                params!["c:\\p\\", "c:\\p]"],
                |r| r.get(3),
            )
            .unwrap();
        assert!(plan.contains("USING INDEX") || plan.contains("USING COVERING INDEX"), "{plan}");
    }

    #[test]
    fn mark_missing_checks_rows_missing_from_the_snapshot() {
        let db = Db::open_in_memory().unwrap();
        // Renamed into this name (F2, paste) after the listing snapshot was taken.
        db.set_rating(&one("C:\\p\\Renamed.jpg"), 3).unwrap();
        db.set_rating(&[("C:\\p\\gone.jpg".to_string(), stat(2))], 1).unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        db.mark_missing("C:\\p", &[], 7, |p| {
            asked.borrow_mut().push(p.to_string());
            p == "C:\\p\\Renamed.jpg"
        })
        .unwrap();
        // The stored spelling is what gets checked on disk.
        asked.borrow_mut().sort();
        assert_eq!(*asked.borrow(), ["C:\\p\\Renamed.jpg", "C:\\p\\gone.jpg"]);
        let marked: Vec<(String, Option<i64>)> = db
            .conn
            .prepare("SELECT path, missing_since_ms FROM files ORDER BY path_key")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(marked, [("C:\\p\\gone.jpg".to_string(), Some(7)), ("C:\\p\\Renamed.jpg".to_string(), None)]);
    }

    #[test]
    fn prune_missing_after_30_days() {
        let db = Db::open_in_memory().unwrap();
        let day = 86_400_000i64;
        let now = 100 * day;
        let (a, b, c) = ("C:\\p\\a.jpg", "C:\\p\\b.jpg", "C:\\p\\sub\\c.jpg");
        for (i, p) in [a, b, c].iter().enumerate() {
            db.set_rating(&[(p.to_string(), stat(i as u64))], 2).unwrap();
        }
        db.add_tag(&one(a), "t").unwrap();
        db.mark_missing("C:\\p", &["c:\\P\\B.jpg".to_string()], now, |_| false).unwrap();
        // a is missing; b is present; c is in a subfolder and untouched.
        assert_eq!(db.prune_missing(now - 30 * day).unwrap(), 0);
        assert_eq!(count(&db, "files"), 3);
        // Reappearing clears the mark.
        db.mark_missing("C:\\p", &[a.to_string(), b.to_string()], now + day, |_| false).unwrap();
        assert_eq!(db.prune_missing(now + 2 * day).unwrap(), 0);
        db.mark_missing("C:\\p", &[b.to_string()], now, |_| false).unwrap();
        assert_eq!(db.prune_missing(now + 1).unwrap(), 1);
        assert_eq!(count(&db, "files"), 2);
        assert_eq!(count(&db, "ratings"), 2);
        assert_eq!((count(&db, "file_tags"), count(&db, "tags")), (0, 0));
    }

    #[test]
    fn a_folder_keeps_its_sort_when_it_is_renamed() {
        let db = Db::open_in_memory().unwrap();
        db.save_folder_sort("C:\\p\\Tur", SortKey::Taken, true).unwrap();
        db.save_folder_sort("C:\\p\\Tur\\Dag 1", SortKey::Size, false).unwrap();
        db.save_folder_sort("C:\\p\\Tur 2", SortKey::Type, false).unwrap();
        db.paths_changed(&[PathChange { old: "C:\\p\\Tur".into(), new: "C:\\p\\Ferie".into(), folder: true }]).unwrap();
        let sort = |f: &str| db.view_state(f).unwrap().map(|v| (v.sort, v.sort_desc));
        assert_eq!(sort("C:\\p\\Ferie"), Some((SortKey::Taken, true)));
        assert_eq!(sort("C:\\p\\Ferie\\Dag 1"), Some((SortKey::Size, false)));
        assert_eq!(sort("C:\\p\\Tur"), None);
        assert_eq!(sort("C:\\p\\Tur 2"), Some((SortKey::Type, false)));
    }

    #[test]
    fn view_state_rating_filter_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        let mut s = ViewState {
            folder: "C:\\f".into(),
            scroll_offset: 0.0,
            selected_path: None,
            sort: SortKey::Rating,
            sort_desc: true,
            filter: Filter::All,
            thumb_size: 1,
            rating_filter: RatingFilter::Min(3),
            tag_filter: None,
        };
        db.save_view_state(&s).unwrap();
        assert_eq!(db.view_state("C:\\f").unwrap(), Some(s.clone()));
        s.rating_filter = RatingFilter::Rejected;
        db.save_view_state(&s).unwrap();
        assert_eq!(db.view_state("C:\\f").unwrap(), Some(s));
        assert_eq!(serde_json::to_string(&RatingFilter::Min(4)).unwrap(), "\"4\"");
        assert_eq!(serde_json::from_str::<RatingFilter>("\"unrated\"").unwrap(), RatingFilter::Unrated);
        assert!(serde_json::from_str::<RatingFilter>("\"6\"").is_err());
    }
}
