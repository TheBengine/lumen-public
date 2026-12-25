//! The background half of opening a folder: library rows follow files that were moved or renamed
//! outside Lumen (matched by file identity), rows of files gone from the folder are marked missing,
//! and at startup rows missing for 30 days are pruned.

use super::file_id::file_id;
use super::FileStat;
use crate::commands::{lock, AppState};
use crate::db::{now_ms, Db};
use crate::error::MediaError;
use crate::scan::Entry;
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

pub const EVENT_LIBRARY_CHANGED: &str = "library-changed";

/// Rows of deleted files are kept this long (a restore from the Recycle Bin relinks them).
pub const MISSING_KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// `library-changed`: library rows that followed files moved outside Lumen, as `[old, new]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryChanged {
    pub moved: Vec<(String, String)>,
}

/// Reads a file's `(volume serial, file index)`; injected so tests can count the reads.
pub(crate) type ReadId<'a> = &'a dyn Fn(&Path) -> Result<(u64, u64), MediaError>;

/// Background half of opening `folder`: listed `files` without a library row whose identity
/// matches a row of a vanished file take over that row (moved or renamed outside Lumen); then rows
/// of files no longer in the folder are marked missing. Returns the `(old, new)` relinks. Stops
/// without writing anything once `superseded` says a newer folder was opened.
pub(crate) fn relink_folder(
    db: &Mutex<Db>,
    folder: &str,
    files: &[Entry],
    now: i64,
    superseded: &dyn Fn() -> bool,
    read_id: ReadId,
) -> Result<Vec<(String, String)>, MediaError> {
    let paths: Vec<String> = files.iter().map(|e| e.path.clone()).collect();
    let (known, stamps) = {
        let db = lock(db);
        (db.paths_with_rows(&paths)?, db.identity_stamps()?)
    };
    // `Db::relink` only takes over a row of the same size and modified time, and the listing
    // already has both, so only files matching such a row have their identity read (an open per
    // file, slow on network drives). This runs without holding the database.
    let mut candidates = Vec::new();
    let wanted = |e: &&Entry| !known.contains(&e.path.to_lowercase()) && stamps.contains(&(e.size as i64, e.modified_ms));
    for e in files.iter().filter(wanted) {
        if superseded() {
            return Ok(Vec::new());
        }
        match read_id(Path::new(&e.path)) {
            Ok(id) => candidates.push((e.path.clone(), FileStat { size: e.size, modified_ms: e.modified_ms, id: Some(id) })),
            // Deleted since the scan: the watcher reports it; nothing to relink.
            Err(MediaError::NotFound(_)) => {}
            Err(err) => eprintln!("lumen: relink: could not read the identity of {}: {err}", e.path),
        }
    }
    let db = lock(db);
    if superseded() {
        return Ok(Vec::new());
    }
    let exists = |p: &str| Path::new(p).exists();
    let moved = if candidates.is_empty() { Vec::new() } else { db.relink(&candidates, exists)? };
    // The listing is a snapshot: a file renamed or pasted into the folder since then is checked on
    // disk before it is called missing.
    db.mark_missing(folder, &paths, now, exists)?;
    Ok(moved)
}

/// Starts the relink job for a folder `open_folder` just listed in `view` (open number `seq`).
pub(crate) fn spawn_relink(app: &AppHandle, view: String, seq: u64, folder: String, files: Vec<Entry>) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("relink".into()).spawn(move || {
        let Some(st) = app.try_state::<AppState>() else {
            eprintln!("lumen: application state missing; not relinking {folder}");
            return;
        };
        let superseded = || !st.views.is_current(&view, seq);
        match relink_folder(&st.db, &folder, &files, now_ms(), &superseded, &|p| file_id(p)) {
            Ok(moved) if moved.is_empty() => {}
            Ok(moved) => {
                if let Err(e) = app.emit(EVENT_LIBRARY_CHANGED, LibraryChanged { moved }) {
                    eprintln!("lumen: could not emit library change: {e}");
                }
            }
            Err(e) => eprintln!("lumen: relinking library rows in {folder} failed: {e}"),
        }
    });
    if let Err(e) = spawned {
        eprintln!("lumen: could not start relinking for the opened folder: {e}");
    }
}

/// Startup: deletes library rows of files missing for 30 days.
pub fn prune_missing_rows(app: &AppHandle) {
    let Some(st) = app.try_state::<AppState>() else {
        eprintln!("lumen: application state missing; library rows not pruned");
        return;
    };
    let pruned = lock(&st.db).prune_missing(now_ms() - MISSING_KEEP_MS);
    match pruned {
        Ok(0) => {}
        Ok(n) => eprintln!("lumen: pruned {n} library rows of files missing for 30 days"),
        Err(e) => eprintln!("lumen: could not prune missing library rows: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_commands::{get_meta_impl, set_rating_impl};
    use crate::protocol::AllowList;
    use crate::scan::entry_for;
    use std::cell::RefCell;
    use std::fs;
    use std::path::PathBuf;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn db() -> Mutex<Db> {
        Mutex::new(Db::open_in_memory().unwrap())
    }

    fn entries(paths: &[&PathBuf]) -> Vec<Entry> {
        paths.iter().map(|p| entry_for(p).unwrap()).collect()
    }

    fn missing_since(db: &Mutex<Db>, p: &Path) -> Option<i64> {
        lock(db)
            .conn
            .query_row("SELECT missing_since_ms FROM files WHERE path_key = ?1", [s(p).to_lowercase()], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn relink_job_follows_outside_rename_and_marks_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, gone) = (dir.path().join("a.jpg"), dir.path().join("b.jpg"), dir.path().join("gone.jpg"));
        fs::write(&a, b"x").unwrap();
        fs::write(&gone, b"y").unwrap();
        let (allow, db) = (AllowList::new(), db());
        allow.set_folder(dir.path().to_path_buf());
        set_rating_impl(&allow, &db, &[s(&a), s(&gone)], 5).unwrap();
        fs::rename(&a, &b).unwrap();
        fs::remove_file(&gone).unwrap();
        let moved = relink_folder(&db, &s(dir.path()), &entries(&[&b]), 1_000, &|| false, &|p| file_id(p)).unwrap();
        assert_eq!(moved, vec![(s(&a), s(&b))]);
        assert_eq!(get_meta_impl(&allow, &db, &[s(&b)]).unwrap()[&s(&b)].stars, 5);
        assert_eq!(missing_since(&db, &gone), Some(1_000));
        // Superseded by a newer folder: nothing is written.
        fs::rename(&b, &a).unwrap();
        let listing = entries(&[&a]);
        assert!(relink_folder(&db, &s(dir.path()), &listing, 2_000, &|| true, &|p| file_id(p)).unwrap().is_empty());
        assert!(get_meta_impl(&allow, &db, &[s(&a)]).unwrap().is_empty());
        let v = serde_json::to_value(LibraryChanged { moved: vec![("o".into(), "n".into())] }).unwrap();
        assert_eq!(v, serde_json::json!({ "moved": [["o", "n"]] }));
    }

    #[test]
    fn only_files_matching_a_row_size_and_mtime_have_their_identity_read() {
        let dir = tempfile::tempdir().unwrap();
        let (rated, renamed, other) =
            (dir.path().join("rated.jpg"), dir.path().join("renamed.jpg"), dir.path().join("other.jpg"));
        fs::write(&rated, b"x").unwrap();
        fs::write(&other, b"a different size").unwrap();
        let (allow, db) = (AllowList::new(), db());
        allow.set_folder(dir.path().to_path_buf());
        set_rating_impl(&allow, &db, &[s(&rated)], 2).unwrap();
        fs::rename(&rated, &renamed).unwrap();
        let read = RefCell::new(Vec::new());
        let counting = |p: &Path| {
            read.borrow_mut().push(p.to_path_buf());
            file_id(p)
        };
        let moved = relink_folder(&db, &s(dir.path()), &entries(&[&renamed, &other]), 1, &|| false, &counting).unwrap();
        assert_eq!(moved, vec![(s(&rated), s(&renamed))]);
        assert_eq!(*read.borrow(), std::slice::from_ref(&renamed));
        // Nothing to relink at all: no identity is read.
        read.borrow_mut().clear();
        relink_folder(&db, &s(dir.path()), &entries(&[&renamed, &other]), 2, &|| false, &counting).unwrap();
        assert!(read.borrow().is_empty());
    }

    #[test]
    fn a_file_renamed_after_the_listing_is_not_marked_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.jpg"), dir.path().join("b.jpg"));
        fs::write(&a, b"x").unwrap();
        let (allow, db) = (AllowList::new(), db());
        allow.set_folder(dir.path().to_path_buf());
        set_rating_impl(&allow, &db, &[s(&a)], 4).unwrap();
        let snapshot = entries(&[&a]);
        // F2 while the job runs: the row follows to b.jpg, which the snapshot does not list.
        fs::rename(&a, &b).unwrap();
        lock(&db).path_changed(&s(&a), &s(&b)).unwrap();
        relink_folder(&db, &s(dir.path()), &snapshot, 1_000, &|| false, &|p| file_id(p)).unwrap();
        assert_eq!(missing_since(&db, &b), None);
    }
}
