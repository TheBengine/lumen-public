use crate::edit::recipe::Recipe;
use crate::error::MediaError;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    Name,
    Modified,
    Size,
    Type,
    Rating,
    /// Date taken (EXIF), else the modified time; read by `media_info::dates_taken`.
    Taken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    All,
    Image,
    Video,
    Audio,
}

/// Rating filter for the grid. Serialized as "any" | "1".."5" | "rejected" | "unrated".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum RatingFilter {
    Any,
    /// At least this many stars (1..=5).
    Min(u8),
    Rejected,
    Unrated,
}

impl From<RatingFilter> for String {
    fn from(f: RatingFilter) -> String {
        match f {
            RatingFilter::Any => "any".into(),
            RatingFilter::Min(n) => n.to_string(),
            RatingFilter::Rejected => "rejected".into(),
            RatingFilter::Unrated => "unrated".into(),
        }
    }
}

impl TryFrom<String> for RatingFilter {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        match s.as_str() {
            "any" => Ok(RatingFilter::Any),
            "rejected" => Ok(RatingFilter::Rejected),
            "unrated" => Ok(RatingFilter::Unrated),
            "1" | "2" | "3" | "4" | "5" => Ok(RatingFilter::Min(s.parse().map_err(|_| s.clone())?)),
            other => Err(format!("bad rating filter '{other}'")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewState {
    pub folder: String,
    pub scroll_offset: f64,
    pub selected_path: Option<String>,
    pub sort: SortKey,
    pub sort_desc: bool,
    pub filter: Filter,
    /// Tile edge in px (older views stored 0, 1 or 2: small, medium, large).
    pub thumb_size: u16,
    pub rating_filter: RatingFilter,
    /// Only files with this tag (by name, any case); None shows every file.
    #[serde(default)]
    pub tag_filter: Option<String>,
}

pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"),
    include_str!("../migrations/002_edits.sql"),
    include_str!("../migrations/003_library.sql"),
    include_str!("../migrations/004_playback.sql"),
    include_str!("../migrations/005_grid_media_info.sql"),
    include_str!("../migrations/006_grid_places_pinned.sql"),
    include_str!("../migrations/007_grid_view_tag.sql"),
    include_str!("../migrations/008_editor_presets.sql"),
    include_str!("../migrations/009_editor_saved_copy.sql"),
    include_str!("../migrations/010_editor_copies.sql"),
    include_str!("../migrations/011_editor_copy_source.sql"),
    include_str!("../migrations/012_fileops_edits_path_index.sql"),
    include_str!("../migrations/013_shell_recent.sql"),
    include_str!("../migrations/014_grid_folder_sort.sql"),
];

/// Recent folders kept by `prune_shell_tables`.
pub const RECENT_KEEP: usize = 200;
/// Saved views of folders not opened for this long are dropped.
pub const VIEW_STATE_MAX_AGE_MS: i64 = 180 * 24 * 60 * 60 * 1000;

/// Tile edge of a folder without a saved view (`DEFAULT_TILE` in src/app/usePane.ts).
const DEFAULT_TILE: u16 = 170;

/// A stored edit recipe for one file.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRecord {
    pub recipe: Recipe,
    pub updated_ms: i64,
    pub saved_path: Option<String>,
    pub saved_ms: Option<i64>,
}

/// What ties a saved copy to its source: the source's and the copy's (size, modified_ms) when the
/// copy was written. A later save replaces the copy only while both still match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyStamp {
    pub source: (u64, i64),
    pub copy: (u64, i64),
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn sort_to_str(s: SortKey) -> &'static str {
    match s {
        SortKey::Name => "name",
        SortKey::Modified => "modified",
        SortKey::Size => "size",
        SortKey::Type => "type",
        SortKey::Rating => "rating",
        SortKey::Taken => "taken",
    }
}

fn sort_from_str(s: &str) -> Result<SortKey, MediaError> {
    match s {
        "name" => Ok(SortKey::Name),
        "modified" => Ok(SortKey::Modified),
        "size" => Ok(SortKey::Size),
        "type" => Ok(SortKey::Type),
        "rating" => Ok(SortKey::Rating),
        "taken" => Ok(SortKey::Taken),
        other => Err(MediaError::Io(format!("database: bad sort value '{other}'"))),
    }
}

fn filter_to_str(f: Filter) -> &'static str {
    match f {
        Filter::All => "all",
        Filter::Image => "image",
        Filter::Video => "video",
        Filter::Audio => "audio",
    }
}

fn filter_from_str(s: &str) -> Result<Filter, MediaError> {
    match s {
        "all" => Ok(Filter::All),
        "image" => Ok(Filter::Image),
        "video" => Ok(Filter::Video),
        "audio" => Ok(Filter::Audio),
        other => Err(MediaError::Io(format!("database: bad filter value '{other}'"))),
    }
}

pub struct Db {
    pub(crate) conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Db, MediaError> {
        let conn = Connection::open(path)?;
        // `journal_mode` returns a row, so it must be read rather than executed.
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        // WAL's recommended level: still crash-safe, but a commit no longer waits for an fsync
        // while holding the one database lock (ratings, view saves, settings).
        conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY")?;
        let db = Self::init(conn)?;
        db.fold_wal();
        Ok(db)
    }

    /// Moves everything from the `-wal` file into the main file, so `lumen.db` alone is complete
    /// at every start. Lumen exits without closing the database and SQLite's own fold waits for
    /// about 4 MB of changes, which a database this small takes weeks to reach. A fold that
    /// cannot run now is no error: the changes stay safe in the `-wal` file and are folded later.
    fn fold_wal(&self) {
        match self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0)) {
            Ok(0) => {}
            Ok(_) => eprintln!("lumen: the database is in use elsewhere, its changes are folded in later"),
            Err(e) => eprintln!("lumen: could not fold the database's changes into its main file: {e}"),
        }
    }

    pub fn open_in_memory() -> Result<Db, MediaError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Db, MediaError> {
        // Off by default in SQLite and per-connection; the library tables rely on cascades.
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
        // Unicode lower-casing for case-insensitive matching (SQLite NOCASE is ASCII-only).
        conn.create_scalar_function(
            "ulower",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(ctx.get::<String>(0)?.to_lowercase()),
        )?;
        let db = Db { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<(), MediaError> {
        let current: usize = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn touch_recent(&self, folder: &str) -> Result<(), MediaError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        // Strictly greater than any existing value so ordering is stable within one millisecond.
        self.conn.execute(
            "INSERT INTO recent_folders (path, last_opened)
             VALUES (?1, MAX(?2, (SELECT COALESCE(MAX(last_opened), 0) + 1 FROM recent_folders)))
             ON CONFLICT(path) DO UPDATE SET last_opened = excluded.last_opened",
            rusqlite::params![folder, now],
        )?;
        Ok(())
    }

    pub fn recent_folders(&self, limit: usize) -> Result<Vec<String>, MediaError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path FROM recent_folders ORDER BY last_opened DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit as i64], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Removes `folder` from the recent list (its saved view stays until the prune).
    pub fn forget_recent(&self, folder: &str) -> Result<(), MediaError> {
        self.conn.execute("DELETE FROM recent_folders WHERE ulower(path) = ulower(?1)", [folder])?;
        Ok(())
    }

    /// Keeps the newest `RECENT_KEEP` recent folders and drops saved views of folders that are no
    /// longer recent or were last opened before `now_ms - VIEW_STATE_MAX_AGE_MS`.
    /// Returns (recent rows, view rows) removed.
    pub fn prune_shell_tables(&self, now_ms: i64) -> Result<(usize, usize), MediaError> {
        let recent = self.conn.execute(
            "DELETE FROM recent_folders WHERE path NOT IN
               (SELECT path FROM recent_folders ORDER BY last_opened DESC LIMIT ?1)",
            [RECENT_KEEP as i64],
        )?;
        // Case-insensitive, like Windows paths: a view saved as `c:\photos` before paths took
        // their on-disk case belongs to the recent `C:\Photos`.
        let views = self.conn.execute(
            "DELETE FROM view_state WHERE ulower(folder) NOT IN
               (SELECT ulower(path) FROM recent_folders WHERE last_opened >= ?1)",
            [now_ms - VIEW_STATE_MAX_AGE_MS],
        )?;
        Ok((recent, views))
    }

    pub fn last_folder(&self) -> Result<Option<String>, MediaError> {
        Ok(self.recent_folders(1)?.into_iter().next())
    }

    /// Saves the view of `s.folder`, replacing one saved under another spelling of that folder.
    pub fn save_view_state(&self, s: &ViewState) -> Result<(), MediaError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM view_state WHERE ulower(folder) = ulower(?1) AND folder <> ?1", [&s.folder])?;
        tx.execute(
            "INSERT OR REPLACE INTO view_state
             (folder, scroll_offset, selected_path, sort, sort_desc, filter, thumb_size, rating_filter, tag_filter)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                s.folder,
                s.scroll_offset,
                s.selected_path,
                sort_to_str(s.sort),
                s.sort_desc,
                filter_to_str(s.filter),
                s.thumb_size,
                String::from(s.rating_filter),
                s.tag_filter
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remembers what the user chose to sort `folder` by. Only a choice comes here: a view saved
    /// for another reason (scrolling, a second tab on the folder) never changes it.
    pub fn save_folder_sort(&self, folder: &str, sort: SortKey, desc: bool) -> Result<(), MediaError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM folder_sort WHERE ulower(folder) = ulower(?1)", [folder])?;
        tx.execute(
            "INSERT INTO folder_sort (folder, sort, sort_desc) VALUES (?1, ?2, ?3)",
            rusqlite::params![folder, sort_to_str(sort), desc],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn folder_sort(&self, folder: &str) -> Result<Option<(SortKey, bool)>, MediaError> {
        let mut stmt = self.conn.prepare(
            "SELECT sort, sort_desc FROM folder_sort WHERE ulower(folder) = ulower(?1) ORDER BY folder = ?1 DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([folder])?;
        match rows.next()? {
            Some(r) => Ok(Some((sort_from_str(&r.get::<_, String>(0)?)?, r.get(1)?))),
            None => Ok(None),
        }
    }

    /// How `folder` was left, sorted as the user chose for it. A folder whose view is gone (no
    /// longer recent) but whose sort was chosen gets a fresh view with that sort.
    pub fn view_state(&self, folder: &str) -> Result<Option<ViewState>, MediaError> {
        let view = self.saved_view(folder)?;
        let Some((sort, sort_desc)) = self.folder_sort(folder)? else {
            return Ok(view);
        };
        let view = view.unwrap_or_else(|| ViewState {
            folder: folder.to_string(),
            scroll_offset: 0.0,
            selected_path: None,
            sort,
            sort_desc,
            filter: Filter::All,
            thumb_size: DEFAULT_TILE,
            rating_filter: RatingFilter::Any,
            tag_filter: None,
        });
        Ok(Some(ViewState { sort, sort_desc, ..view }))
    }

    /// The `view_state` row of `folder` in any spelling (Windows paths ignore case), this exact one first.
    fn saved_view(&self, folder: &str) -> Result<Option<ViewState>, MediaError> {
        let mut stmt = self.conn.prepare(
            "SELECT scroll_offset, selected_path, sort, sort_desc, filter, thumb_size, rating_filter, tag_filter
             FROM view_state WHERE ulower(folder) = ulower(?1) ORDER BY folder = ?1 DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([folder])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(ViewState {
            folder: folder.to_string(),
            scroll_offset: r.get(0)?,
            selected_path: r.get(1)?,
            sort: sort_from_str(&r.get::<_, String>(2)?)?,
            sort_desc: r.get(3)?,
            filter: filter_from_str(&r.get::<_, String>(4)?)?,
            thumb_size: r.get(5)?,
            rating_filter: RatingFilter::try_from(r.get::<_, String>(6)?)
                .map_err(|e| MediaError::Io(format!("database: {e}")))?,
            tag_filter: r.get(7)?,
        }))
    }

    /// Looks up edit records for files as they are on disk now: (path, size, modified_ms).
    /// Records whose size or mtime differ are deleted; their paths are returned as the second value.
    pub fn get_edits(
        &self,
        files: &[(String, u64, i64)],
    ) -> Result<(HashMap<String, EditRecord>, Vec<String>), MediaError> {
        let mut found = HashMap::new();
        let mut reset = Vec::new();
        let mut select = self.conn.prepare(
            "SELECT size, modified_ms, recipe, updated_ms, saved_path, saved_ms
             FROM edits WHERE path = ?1",
        )?;
        for (path, size, modified_ms) in files {
            let mut rows = select.query([path])?;
            let Some(r) = rows.next()? else { continue };
            let stored_size: i64 = r.get(0)?;
            let stored_mtime: i64 = r.get(1)?;
            if stored_size != *size as i64 || stored_mtime != *modified_ms {
                reset.push(path.clone());
                continue;
            }
            let json: String = r.get(2)?;
            let recipe: Recipe = match serde_json::from_str(&json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("lumen: dropping undecodable edit recipe for '{path}': {e}");
                    reset.push(path.clone());
                    continue;
                }
            };
            found.insert(
                path.clone(),
                EditRecord { recipe, updated_ms: r.get(3)?, saved_path: r.get(4)?, saved_ms: r.get(5)? },
            );
        }
        drop(select);
        for path in &reset {
            self.clear_edit(path)?;
            // A changed source is a different picture: its earlier copy is not one of it.
            if let Some((_, size, modified_ms)) = files.iter().find(|f| &f.0 == path) {
                self.drop_stale_copy(path, (*size, *modified_ms))?;
            }
        }
        Ok((found, reset))
    }

    /// Upserts the recipe for a file. An unedited recipe removes the row instead.
    /// Saved-copy markers (`saved_path`, `saved_ms`) are kept across upserts.
    pub fn save_edit(
        &self,
        path: &str,
        size: u64,
        modified_ms: i64,
        recipe: &Recipe,
    ) -> Result<(), MediaError> {
        if recipe.is_unedited() {
            return self.clear_edit(path);
        }
        let json = serde_json::to_string(recipe)
            .map_err(|e| MediaError::Io(format!("database: cannot encode recipe: {e}")))?;
        self.conn.execute(
            "INSERT INTO edits (path, size, modified_ms, recipe, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET
                size = excluded.size, modified_ms = excluded.modified_ms,
                recipe = excluded.recipe, updated_ms = excluded.updated_ms",
            rusqlite::params![path, size as i64, modified_ms, json, now_ms()],
        )?;
        Ok(())
    }

    pub fn mark_saved(&self, path: &str, saved_path: &str) -> Result<(), MediaError> {
        self.mark_saved_copy(path, saved_path, None)
    }

    /// Like [`Db::mark_saved`], with the source's and the copy's size and modified time as written
    /// (so a later save can tell that the source is the same picture and nobody changed the copy
    /// since). The edit record (if the image has edits) is marked saved; the copy itself is
    /// remembered in `edit_copies`, apart from the recipe, so a save without edits or after a
    /// reset still finds it. Without `written` the copy cannot be checked later, so it is forgotten.
    pub fn mark_saved_copy(&self, path: &str, saved_path: &str, written: Option<CopyStamp>) -> Result<(), MediaError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE edits SET saved_path = ?2, saved_ms = ?3 WHERE path = ?1",
            rusqlite::params![path, saved_path, now_ms()],
        )?;
        match written {
            Some(CopyStamp { source, copy }) => tx.execute(
                "INSERT INTO edit_copies (path, saved_path, saved_size, saved_mtime_ms, source_size, source_mtime_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET
                    saved_path = excluded.saved_path, saved_size = excluded.saved_size,
                    saved_mtime_ms = excluded.saved_mtime_ms, source_size = excluded.source_size,
                    source_mtime_ms = excluded.source_mtime_ms",
                rusqlite::params![path, saved_path, copy.0 as i64, copy.1, source.0 as i64, source.1],
            )?,
            None => tx.execute("DELETE FROM edit_copies WHERE path = ?1", [path])?,
        };
        tx.commit()?;
        Ok(())
    }

    /// The copy last saved of `path` with its size and modified time as written, if recorded and
    /// `path` is still the source it was saved from: `source` is its (size, modified_ms) now. A
    /// record of an earlier file at this path (replaced, or a new file with a reused name) is
    /// deleted, as [`Db::get_edits`] does with a stale recipe.
    pub fn saved_copy(&self, path: &str, source: (u64, i64)) -> Result<Option<(String, u64, i64)>, MediaError> {
        if self.drop_stale_copy(path, source)? {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare("SELECT saved_path, saved_size, saved_mtime_ms FROM edit_copies WHERE path = ?1")?;
        let mut rows = stmt.query([path])?;
        let Some(r) = rows.next()? else { return Ok(None) };
        Ok(Some((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?)))
    }

    /// Deletes the copy record of `path` unless it was saved from a source with this
    /// (size, modified_ms). Returns whether a record was deleted.
    fn drop_stale_copy(&self, path: &str, source: (u64, i64)) -> Result<bool, MediaError> {
        let n = self.conn.execute(
            "DELETE FROM edit_copies WHERE path = ?1
               AND (source_size IS NOT ?2 OR source_mtime_ms IS NOT ?3)",
            rusqlite::params![path, source.0 as i64, source.1],
        )?;
        Ok(n > 0)
    }

    /// The original was replaced: a copy saved of it earlier is no longer one of this file.
    pub fn forget_saved_copy(&self, path: &str) -> Result<(), MediaError> {
        self.conn.execute("DELETE FROM edit_copies WHERE path = ?1", [path])?;
        Ok(())
    }

    pub fn clear_edit(&self, path: &str) -> Result<(), MediaError> {
        self.conn.execute("DELETE FROM edits WHERE path = ?1", [path])?;
        Ok(())
    }

    /// The user's editor presets (name, recipe JSON), oldest first.
    pub fn list_presets(&self) -> Result<Vec<(String, String)>, MediaError> {
        let mut stmt = self.conn.prepare("SELECT name, recipe FROM edit_presets ORDER BY created_ms, name")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Stores (or replaces) a preset; a replaced one keeps its place.
    pub fn save_preset(&self, name: &str, recipe_json: &str) -> Result<(), MediaError> {
        self.conn.execute(
            "INSERT INTO edit_presets (name, recipe, created_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(name) DO UPDATE SET recipe = excluded.recipe",
            rusqlite::params![name, recipe_json, now_ms()],
        )?;
        Ok(())
    }

    pub fn delete_preset(&self, name: &str) -> Result<(), MediaError> {
        self.conn.execute("DELETE FROM edit_presets WHERE name = ?1", [name])?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, MediaError> {
        let mut stmt = self.conn.prepare("SELECT value FROM settings WHERE key = ?1")?;
        let mut rows = stmt.query([key])?;
        match rows.next()? {
            Some(r) => Ok(Some(r.get(0)?)),
            None => Ok(None),
        }
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), MediaError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            [key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_folders_newest_first_and_deduped() {
        let db = Db::open_in_memory().unwrap();
        db.touch_recent("A").unwrap();
        db.touch_recent("B").unwrap();
        db.touch_recent("A").unwrap();
        assert_eq!(db.recent_folders(10).unwrap(), vec!["A", "B"]);
        assert_eq!(db.recent_folders(1).unwrap(), vec!["A"]);
        assert_eq!(db.last_folder().unwrap(), Some("A".to_string()));
    }

    fn vs(folder: &str) -> ViewState {
        ViewState {
            folder: folder.into(),
            scroll_offset: 0.0,
            selected_path: None,
            sort: SortKey::Name,
            sort_desc: false,
            filter: Filter::All,
            thumb_size: 170,
            rating_filter: RatingFilter::Any,
            tag_filter: None,
        }
    }

    fn recent_at(db: &Db, path: &str, ms: i64) {
        db.conn
            .execute("INSERT OR REPLACE INTO recent_folders (path, last_opened) VALUES (?1, ?2)", rusqlite::params![path, ms])
            .unwrap();
    }

    #[test]
    fn prune_keeps_newest_recent_and_drops_old_views() {
        let db = Db::open_in_memory().unwrap();
        let now = 1_000_000_000_000i64;
        for i in 0..(RECENT_KEEP as i64 + 5) {
            recent_at(&db, &format!("C:/f{i}"), now - 1000 + i);
        }
        recent_at(&db, "C:/old", now - VIEW_STATE_MAX_AGE_MS - 1);
        db.save_view_state(&vs("C:/old")).unwrap();
        db.save_view_state(&vs("C:/f204")).unwrap();
        db.save_view_state(&vs("C:/never-recent")).unwrap();
        let (recent, views) = db.prune_shell_tables(now).unwrap();
        assert_eq!(recent, 6, "the 5 oldest f* and 'old' are past the newest 200");
        assert_eq!(views, 2);
        assert_eq!(db.recent_folders(1000).unwrap().len(), RECENT_KEEP);
        assert!(db.view_state("C:/f204").unwrap().is_some());
        assert!(db.view_state("C:/old").unwrap().is_none());
        assert!(db.view_state("C:/never-recent").unwrap().is_none());
    }

    #[test]
    fn a_chosen_sort_outlives_the_recent_list_and_other_saves() {
        let db = Db::open_in_memory().unwrap();
        let now = 1_000_000_000_000i64;
        recent_at(&db, "C:/Photos", now);
        db.save_view_state(&ViewState { thumb_size: 300, ..vs("C:/Photos") }).unwrap();
        db.save_folder_sort("C:/Photos", SortKey::Taken, true).unwrap();
        // A second tab still showing the old order saves its scroll position.
        db.save_view_state(&ViewState { scroll_offset: 50.0, thumb_size: 300, ..vs("C:/Photos") }).unwrap();
        let v = db.view_state("C:/Photos").unwrap().unwrap();
        assert_eq!((v.sort, v.sort_desc, v.thumb_size, v.scroll_offset), (SortKey::Taken, true, 300, 50.0));
        // Removed from the recent folders: the view goes at the next start, the sort stays.
        db.forget_recent("C:/Photos").unwrap();
        assert_eq!(db.prune_shell_tables(now).unwrap().1, 1);
        let v = db.view_state("c:/photos").unwrap().unwrap();
        assert_eq!(v, ViewState { sort: SortKey::Taken, sort_desc: true, ..vs("c:/photos") });
        // Back to name order is a choice too, whatever the spelling; one row per folder.
        db.save_folder_sort("c:/PHOTOS", SortKey::Name, false).unwrap();
        assert_eq!(db.view_state("C:/Photos").unwrap().unwrap().sort, SortKey::Name);
        let rows: i64 = db.conn.query_row("SELECT COUNT(*) FROM folder_sort", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        assert_eq!(db.view_state("C:/Other").unwrap(), None);
    }

    #[test]
    fn migration_014_keeps_the_sorts_chosen_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lumen.db");
        let db = Db::open(&p).unwrap();
        db.save_view_state(&ViewState { sort: SortKey::Size, sort_desc: true, ..vs("C:/a") }).unwrap();
        db.save_view_state(&vs("C:/b")).unwrap();
        db.conn.execute_batch("DROP TABLE folder_sort; PRAGMA user_version = 13").unwrap();
        drop(db);
        let db = Db::open(&p).unwrap();
        db.prune_shell_tables(0).unwrap();
        let v = db.view_state("C:/a").unwrap().unwrap();
        assert_eq!((v.sort, v.sort_desc), (SortKey::Size, true));
        assert_eq!(db.view_state("C:/b").unwrap(), None);
    }

    #[test]
    fn views_saved_under_another_spelling_survive_and_are_found() {
        let db = Db::open_in_memory().unwrap();
        let now = 1_000_000_000_000i64;
        // Saved before paths took their on-disk case; the recent entry is now the disk spelling.
        db.save_view_state(&ViewState { thumb_size: 300, ..vs("c:/photos") }).unwrap();
        recent_at(&db, "C:/Photos", now);
        let (_, views) = db.prune_shell_tables(now).unwrap();
        assert_eq!(views, 0, "the view belongs to the recent folder");
        let found = db.view_state("C:/Photos").unwrap().unwrap();
        assert_eq!((found.folder.as_str(), found.thumb_size), ("C:/Photos", 300));
        // Saving under the disk spelling replaces the old row instead of adding a second one.
        db.save_view_state(&ViewState { thumb_size: 200, ..vs("C:/Photos") }).unwrap();
        let rows: i64 = db.conn.query_row("SELECT COUNT(*) FROM view_state", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        assert_eq!(db.view_state("c:/PHOTOS").unwrap().unwrap().thumb_size, 200);
    }

    #[test]
    fn forget_recent_ignores_case() {
        let db = Db::open_in_memory().unwrap();
        db.touch_recent("C:/Photos").unwrap();
        db.touch_recent("D:/Other").unwrap();
        db.forget_recent("c:/photos").unwrap();
        assert_eq!(db.recent_folders(10).unwrap(), vec!["D:/Other"]);
    }

    #[test]
    fn migration_013_merges_recent_spellings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lumen.db");
        let db = Db::open(&p).unwrap();
        db.conn.execute_batch("PRAGMA user_version = 12").unwrap();
        recent_at(&db, "c:/photos", 10);
        recent_at(&db, "C:/Photos", 20);
        recent_at(&db, "C:/Ærø", 5);
        recent_at(&db, "c:/æRØ", 4);
        drop(db);
        let db = Db::open(&p).unwrap();
        assert_eq!(db.recent_folders(10).unwrap(), vec!["C:/Photos", "C:/Ærø"]);
    }

    #[test]
    fn view_state_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        let s = ViewState {
            folder: r"C:\Ferie 2026 #2".into(),
            scroll_offset: 123.5,
            selected_path: Some(r"C:\Ferie 2026 #2\æøå 100%.jpg".into()),
            sort: SortKey::Modified,
            sort_desc: true,
            filter: Filter::Video,
            thumb_size: 3,
            rating_filter: RatingFilter::Any,
            tag_filter: Some("Ferie".into()),
        };
        db.save_view_state(&s).unwrap();
        assert_eq!(db.view_state(&s.folder).unwrap(), Some(s.clone()));
        let s2 = ViewState { selected_path: None, sort: SortKey::Type, tag_filter: None, ..s.clone() };
        db.save_view_state(&s2).unwrap();
        assert_eq!(db.view_state(&s.folder).unwrap(), Some(s2));
        assert_eq!(db.view_state("nope").unwrap(), None);
    }

    #[test]
    fn settings_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.get_setting("k").unwrap(), None);
        db.set_setting("k", "v1").unwrap();
        db.set_setting("k", "v2").unwrap();
        assert_eq!(db.get_setting("k").unwrap(), Some("v2".to_string()));
    }

    #[test]
    fn opening_folds_earlier_changes_into_the_main_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lumen.db");
        let wal = dir.path().join("lumen.db-wal");
        let db = Db::open(&p).unwrap();
        db.set_setting("k", "v").unwrap();
        assert!(std::fs::metadata(&wal).unwrap().len() > 0, "the change waits in the -wal file");
        // Lumen exits without closing the database, so nothing folds the change in on the way out.
        std::mem::forget(db);
        let db = Db::open(&p).unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0);
        // The main file alone (as a backup of just `lumen.db` would have it) holds the setting.
        let copy = dir.path().join("copy.db");
        std::fs::copy(&p, &copy).unwrap();
        let alone = Connection::open(&copy).unwrap();
        let v: String = alone.query_row("SELECT value FROM settings WHERE key = 'k'", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "v");
        assert_eq!(db.get_setting("k").unwrap(), Some("v".to_string()));
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lumen.db");
        let db = Db::open(&p).unwrap();
        db.set_setting("a", "b").unwrap();
        drop(db);
        let db = Db::open(&p).unwrap();
        assert_eq!(db.get_setting("a").unwrap(), Some("b".to_string()));
    }

    fn edited() -> Recipe {
        Recipe { rotate: 90, brightness: 0.25, ..Recipe::default() }
    }

    fn edit_rows(db: &Db) -> i64 {
        db.conn.query_row("SELECT COUNT(*) FROM edits", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn migration_002_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lumen.db");
        drop(Db::open(&p).unwrap());
        let db = Db::open(&p).unwrap();
        assert_eq!(edit_rows(&db), 0);
        let v: i64 = db.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);
    }

    #[test]
    fn save_get_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        let r = edited();
        db.save_edit("a.jpg", 10, 5, &r).unwrap();
        db.mark_saved("a.jpg", "a (edited).jpg").unwrap();
        let (map, reset) = db.get_edits(&[("a.jpg".into(), 10, 5), ("b.jpg".into(), 1, 1)]).unwrap();
        assert!(reset.is_empty());
        assert_eq!(map.len(), 1);
        let rec = &map["a.jpg"];
        assert_eq!(rec.recipe, r);
        assert_eq!(rec.saved_path.as_deref(), Some("a (edited).jpg"));
        assert!(rec.saved_ms.is_some() && rec.updated_ms > 0);
    }

    #[test]
    fn saved_copy_outlives_the_recipe() {
        let db = Db::open_in_memory().unwrap();
        let stamp = |source, copy| Some(CopyStamp { source, copy });
        // A convert-only save: no recipe row, the copy is still remembered.
        db.mark_saved_copy("a.jpg", "R/a.webp", stamp((3, 4), (10, 5))).unwrap();
        assert_eq!(edit_rows(&db), 0);
        assert_eq!(db.saved_copy("a.jpg", (3, 4)).unwrap(), Some(("R/a.webp".to_string(), 10, 5)));
        // Edited, saved, then reset: the recipe goes, the copy stays.
        db.save_edit("b.jpg", 10, 1, &edited()).unwrap();
        db.mark_saved_copy("b.jpg", "R/b.jpg", stamp((10, 1), (20, 6))).unwrap();
        db.save_edit("b.jpg", 10, 1, &Recipe::default()).unwrap();
        assert_eq!(edit_rows(&db), 0);
        assert_eq!(db.saved_copy("b.jpg", (10, 1)).unwrap(), Some(("R/b.jpg".to_string(), 20, 6)));
        // A copy that cannot be checked is forgotten; so is one of a replaced original.
        db.mark_saved_copy("b.jpg", "R/b (2).jpg", None).unwrap();
        assert_eq!(db.saved_copy("b.jpg", (10, 1)).unwrap(), None);
        db.forget_saved_copy("a.jpg").unwrap();
        assert_eq!(db.saved_copy("a.jpg", (3, 4)).unwrap(), None);
    }

    #[test]
    fn saved_copy_belongs_to_the_source_it_was_saved_from() {
        let db = Db::open_in_memory().unwrap();
        db.mark_saved_copy("a.jpg", "R/a.jpg", Some(CopyStamp { source: (3, 4), copy: (10, 5) })).unwrap();
        // A different file now has the name (a camera reusing IMG_0001): not its copy, and the
        // record is gone, so the old file coming back does not get it either.
        assert_eq!(db.saved_copy("a.jpg", (3, 9)).unwrap(), None);
        assert_eq!(db.saved_copy("a.jpg", (3, 4)).unwrap(), None);
        // A changed source found by get_edits drops its copy record with its recipe.
        db.save_edit("b.jpg", 10, 1, &edited()).unwrap();
        db.mark_saved_copy("b.jpg", "R/b.jpg", Some(CopyStamp { source: (10, 1), copy: (20, 6) })).unwrap();
        let (_, reset) = db.get_edits(&[("b.jpg".into(), 11, 2)]).unwrap();
        assert_eq!(reset, vec!["b.jpg".to_string()]);
        assert_eq!(db.saved_copy("b.jpg", (10, 1)).unwrap(), None);
        // An undecodable recipe of an unchanged source leaves the copy alone.
        db.mark_saved_copy("c.jpg", "R/c.jpg", Some(CopyStamp { source: (1, 1), copy: (2, 2) })).unwrap();
        db.conn
            .execute("INSERT INTO edits (path, size, modified_ms, recipe, updated_ms) VALUES ('c.jpg', 1, 1, 'nope', 3)", [])
            .unwrap();
        let (_, reset) = db.get_edits(&[("c.jpg".into(), 1, 1)]).unwrap();
        assert_eq!(reset, vec!["c.jpg".to_string()]);
        assert_eq!(db.saved_copy("c.jpg", (1, 1)).unwrap(), Some(("R/c.jpg".to_string(), 2, 2)));
    }

    #[test]
    fn migrations_007_and_008_keep_copies_whose_source_is_known() {
        let db = Db::open_in_memory().unwrap();
        db.conn.execute_batch("DROP TABLE edit_copies").unwrap();
        db.save_edit("a.jpg", 10, 1, &edited()).unwrap();
        db.conn
            .execute("UPDATE edits SET saved_path = 'R/a.jpg', saved_size = 7, saved_mtime_ms = 8 WHERE path = 'a.jpg'", [])
            .unwrap();
        db.save_edit("b.jpg", 10, 1, &edited()).unwrap();
        let sql = MIGRATIONS.iter().find(|m| m.contains("TABLE IF NOT EXISTS edit_copies")).unwrap();
        db.conn.execute_batch(sql).unwrap();
        // A copy recorded by 007 alone, without a recipe: its source cannot be checked.
        db.conn
            .execute("INSERT INTO edit_copies (path, saved_path, saved_size, saved_mtime_ms) VALUES ('c.jpg', 'R/c.jpg', 1, 2)", [])
            .unwrap();
        let sql = MIGRATIONS.iter().find(|m| m.contains("ADD COLUMN source_size")).unwrap();
        db.conn.execute_batch(sql).unwrap();
        assert_eq!(db.saved_copy("a.jpg", (10, 1)).unwrap(), Some(("R/a.jpg".to_string(), 7, 8)));
        assert_eq!(db.saved_copy("b.jpg", (10, 1)).unwrap(), None);
        let rows: i64 = db.conn.query_row("SELECT COUNT(*) FROM edit_copies", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the copy without a known source is dropped");
    }

    #[test]
    fn stale_record_dropped() {
        let db = Db::open_in_memory().unwrap();
        db.save_edit("a.jpg", 10, 1, &edited()).unwrap();
        let (map, reset) = db.get_edits(&[("a.jpg".into(), 10, 2)]).unwrap();
        assert!(map.is_empty());
        assert_eq!(reset, vec!["a.jpg".to_string()]);
        assert_eq!(edit_rows(&db), 0);
        // A size change drops it too.
        db.save_edit("a.jpg", 10, 1, &edited()).unwrap();
        let (_, reset) = db.get_edits(&[("a.jpg".into(), 11, 1)]).unwrap();
        assert_eq!(reset.len(), 1);
    }

    #[test]
    fn undecodable_recipe_is_dropped_not_fatal() {
        let db = Db::open_in_memory().unwrap();
        db.save_edit("good.jpg", 10, 1, &edited()).unwrap();
        db.conn
            .execute(
                "INSERT INTO edits (path, size, modified_ms, recipe, updated_ms)
                 VALUES ('bad.jpg', 10, 1, '{\"rotate\":\"nope\"}', 0)",
                [],
            )
            .unwrap();
        let (map, reset) = db
            .get_edits(&[("bad.jpg".into(), 10, 1), ("good.jpg".into(), 10, 1)])
            .unwrap();
        assert_eq!(reset, vec!["bad.jpg".to_string()]);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("good.jpg"));
        assert_eq!(edit_rows(&db), 1);
    }

    #[test]
    fn unedited_save_deletes() {
        let db = Db::open_in_memory().unwrap();
        db.save_edit("a.jpg", 10, 1, &edited()).unwrap();
        assert_eq!(edit_rows(&db), 1);
        db.save_edit("a.jpg", 10, 1, &Recipe::default()).unwrap();
        assert_eq!(edit_rows(&db), 0);
        db.save_edit("a.jpg", 10, 1, &edited()).unwrap();
        db.clear_edit("a.jpg").unwrap();
        assert_eq!(edit_rows(&db), 0);
    }
}
