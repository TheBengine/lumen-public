//! Tauri commands for the library (ratings, reject flags, tags, search) and file operations
//! (move, copy, rename, Recycle Bin, clipboard, undo, new folder, drops), plus the file-related
//! settings.
//!
//! As in `edit_commands`, the logic lives in plain `*_impl` functions over the state parts so it
//! can be tested without Tauri. Every path argument is checked against the allow list; move and
//! copy targets are validated by `fileops::transfer` (existing, writable, not in a Recycle Bin).
//! The relink job that runs after a folder opens lives in `library::relink_job`.
//! File operations hold the journal lock for their whole run, so batches and undo never interleave
//! (a second one waits its turn), and report progress as `file-job` events with a Cancel by id.

use crate::commands::{blocking, lock};
use crate::db::Db;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::fileops::jobs::{self, Job, JobSink};
use crate::fileops::journal::{recycle_one, Batch, Journal, Op, RealExecutor, UndoReport};
use crate::fileops::recycle::{has_recycle_bin, recycle_many, Recycled};
use crate::fileops::rename::{self, RenamePreview};
use crate::fileops::transfer::{self, remove_permanently, Item, Names, CANCELLED};
use crate::fileops::{self, clipboard, validate_target_dir, ConflictPolicy, FileResult, Transfer};
use crate::launch;
use crate::library::folder_search::{self, FolderHits};
use crate::library::search::{filter_hits, SearchQuery};
use crate::library::{file_stat, FileMeta, FileStat, PathChange};
use crate::protocol::AllowList;
use crate::scan::{self, Entry, FolderEntry};
use crate::thumbs::ThumbCache;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use tauri::AppHandle;

const SETTING_RECENT_TARGETS: &str = "files.recent_targets";
const SETTING_QUICK_FOLDERS: &str = "files.quick_folders";
const SETTING_NEXT_AFTER_RATING: &str = "viewer.next_after_rating";
const SETTING_CONFIRM_RECYCLE: &str = "files.confirm_recycle";
const RECENT_TARGETS_MAX: usize = 8;
const QUICK_FOLDER_SLOTS: usize = 9;
/// The name a new folder starts with (then "New folder (2)", …), as in Explorer.
const NEW_FOLDER: &str = "New folder";
/// How many of the recent folders a folder search looks below.
const RECENT_ROOTS: usize = 20;

pub const EVENT_FILE_JOB: &str = "file-job";
pub const EVENT_FILE_DROP: &str = "file-drop";
pub const EVENT_DRAG_KEYS: &str = "file-drag-keys";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagCount {
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub folders: Vec<FolderEntry>,
    pub files: Vec<Entry>,
    pub capped: bool,
    /// There may be more folders than the ones listed.
    pub folders_cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedFile {
    pub path: String,
    pub reason: String,
}

/// The wire form of a journal `UndoReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoResult {
    pub label: String,
    pub done: usize,
    pub skipped: Vec<SkippedFile>,
}

impl From<UndoReport> for UndoResult {
    fn from(r: UndoReport) -> Self {
        UndoResult {
            label: r.label,
            done: r.done,
            skipped: r.skipped.into_iter().map(|(path, reason)| SkippedFile { path, reason }).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerPrefs {
    pub next_after_rating: bool,
}

/// The Windows clipboard, injected so tests do not touch the user's clipboard.
pub(crate) trait Clipboard {
    fn set(&self, paths: &[PathBuf], cut: bool) -> Result<(), MediaError>;
    /// The file list and whether it is a cut; `None` when the clipboard holds no files.
    fn get(&self) -> Result<Option<(Vec<PathBuf>, bool)>, MediaError>;
    fn clear(&self) -> Result<(), MediaError>;
}

pub(crate) struct SystemClipboard;

impl Clipboard for SystemClipboard {
    fn set(&self, paths: &[PathBuf], cut: bool) -> Result<(), MediaError> {
        clipboard::set_files(paths, cut)
    }
    fn get(&self) -> Result<Option<(Vec<PathBuf>, bool)>, MediaError> {
        clipboard::get_files()
    }
    fn clear(&self) -> Result<(), MediaError> {
        clipboard::clear()
    }
}

fn check_all(allow: &AllowList, paths: &[String]) -> Result<(), MediaError> {
    paths.iter().try_for_each(|p| check_allowed(allow, p))
}

fn to_paths(paths: &[String]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

fn stats(allow: &AllowList, paths: &[String]) -> Result<Vec<(String, FileStat)>, MediaError> {
    check_all(allow, paths)?;
    paths.iter().map(|p| Ok((p.clone(), file_stat(Path::new(p))?))).collect()
}

/// What every Lumen file operation does when a file or folder changes path: it stays viewable at
/// its new path at once, its thumbnail follows (for a folder, those of everything in it), and the
/// library follows it in one transaction per batch (when the batch ends, or this is dropped).
pub(crate) struct Follow<'a> {
    allow: &'a AllowList,
    db: &'a Mutex<Db>,
    thumbs: Option<&'a ThumbCache>,
    changes: RefCell<Vec<PathChange>>,
    /// Folders that moved, whose files' thumbnails follow when the batch ends.
    folders: RefCell<Vec<(PathBuf, PathBuf)>>,
}

impl<'a> Follow<'a> {
    pub(crate) fn new(allow: &'a AllowList, db: &'a Mutex<Db>, thumbs: Option<&'a ThumbCache>) -> Self {
        Follow { allow, db, thumbs, changes: RefCell::new(Vec::new()), folders: RefCell::new(Vec::new()) }
    }

    pub(crate) fn moved(&self, old: &Path, new: &Path) {
        let folder = new.is_dir();
        if let Some(t) = self.thumbs {
            if folder {
                self.folders.borrow_mut().push((old.to_path_buf(), new.to_path_buf()));
            } else {
                t.moved(old, new, false);
            }
        }
        self.allow.allow_file(new.to_path_buf());
        self.changes.borrow_mut().push(PathChange {
            old: old.to_string_lossy().into_owned(),
            new: new.to_string_lossy().into_owned(),
            folder,
        });
    }

    pub(crate) fn flush(&self) {
        let folders = std::mem::take(&mut *self.folders.borrow_mut());
        if let Some(t) = self.thumbs {
            for (old, new) in &folders {
                t.moved_tree(old, new, false);
            }
        }
        let changes = std::mem::take(&mut *self.changes.borrow_mut());
        if changes.is_empty() {
            return;
        }
        if let Err(e) = lock(self.db).paths_changed(&changes) {
            eprintln!("lumen: ratings, tags and edits of {} moved files could not follow them: {e}", changes.len());
        }
    }
}

impl Drop for Follow<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// "1 file", "3 files"; "1 folder", "2 folders" when all are folders; "4 items" when mixed.
pub(crate) fn items_text(count: usize, folders: usize) -> String {
    let noun = if folders == 0 {
        "file"
    } else if folders == count {
        "folder"
    } else {
        "item"
    };
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The name a batch's target folder goes by in its label: "Ferie", or "D:\" for a drive.
fn target_name(t: &Path) -> String {
    t.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| launch::display(t))
}

/// Toast text of a batch: "Moved 12 files to Ferie", "Renamed 1 folder" (`folders` of the `n`
/// items are folders).
pub(crate) fn batch_label(verb: &str, n: usize, folders: usize, target: Option<&Path>) -> String {
    let what = items_text(n, folders);
    match target {
        Some(t) => format!("{verb} {what} to {}", target_name(t)),
        None => format!("{verb} {what}"),
    }
}

/// The label of a move or copy batch: the items done, and those done in part ("Moved 3 files and
/// part of Trip to Backup"). A batch that only sent a replaced file to the Recycle Bin (the new
/// one then failed) says that.
fn transfer_batch_label(verb: &str, items: &[Item], recycled: usize, target: &Path) -> String {
    let done: Vec<&Item> = items.iter().filter(|i| matches!(i.result, FileResult::Done { .. })).collect();
    let partial: Vec<&Item> = items.iter().filter(|i| i.partial).collect();
    let mut parts = Vec::new();
    if !done.is_empty() {
        parts.push(items_text(done.len(), done.iter().filter(|i| i.folder).count()));
    }
    match partial.as_slice() {
        [] => {}
        [one] => {
            let from = match &one.result {
                FileResult::Done { from, .. }
                | FileResult::Conflict { from, .. }
                | FileResult::Skipped { from, .. }
                | FileResult::Failed { from, .. }
                | FileResult::Recycled { from } => from,
            };
            let name = Path::new(from).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| from.clone());
            parts.push(format!("part of {name}"));
        }
        many => parts.push(format!("parts of {} items", many.len())),
    }
    if parts.is_empty() {
        let files = if recycled == 1 { "1 replaced file".to_string() } else { format!("{recycled} replaced files") };
        return format!("Moved {files} to the Recycle Bin");
    }
    format!("{verb} {} to {}", parts.join(" and "), target_name(target))
}

fn done_pairs(results: &[FileResult]) -> Vec<(PathBuf, PathBuf)> {
    results
        .iter()
        .filter_map(|r| match r {
            FileResult::Done { from, to } => Some((PathBuf::from(from), PathBuf::from(to))),
            _ => None,
        })
        .collect()
}

/// What a move, copy or paste did (`move_files`, `copy_files`, `clipboard_paste`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferOutcome {
    /// One per item, in order.
    pub results: Vec<FileResult>,
    /// `from` of the items that are folders.
    pub folders: Vec<String>,
    /// `from` of the items moved or copied in part although their result is not done (a merge
    /// that failed or was cancelled half way): what did move is in the batch.
    pub partial: Vec<String>,
    /// Whether the batch was journaled, so one Undo (Ctrl+Z) reverses it.
    pub journaled: bool,
}

impl TransferOutcome {
    fn new(items: Vec<Item>, journaled: bool) -> Self {
        let from = |r: &FileResult| match r {
            FileResult::Done { from, .. }
            | FileResult::Conflict { from, .. }
            | FileResult::Skipped { from, .. }
            | FileResult::Failed { from, .. }
            | FileResult::Recycled { from } => from.clone(),
        };
        let folders = items.iter().filter(|i| i.folder).map(|i| from(&i.result)).collect();
        let partial = items.iter().filter(|i| i.partial).map(|i| from(&i.result)).collect();
        TransferOutcome { results: items.into_iter().map(|i| i.result).collect(), folders, partial, journaled }
    }

    fn empty() -> Self {
        TransferOutcome { results: Vec::new(), folders: Vec::new(), partial: Vec::new(), journaled: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferKind {
    Move,
    Copy,
}

/// The state parts a file operation works with.
pub(crate) struct FileOps<'a> {
    pub allow: &'a AllowList,
    pub db: &'a Mutex<Db>,
    pub journal: &'a Mutex<Journal>,
    /// The thumbnail cache, so thumbnails follow moved files (None in tests that do not care).
    pub thumbs: Option<&'a ThumbCache>,
    pub job: &'a dyn JobSink,
}

/// Runs a move or copy batch and journals what it did (moves, copies, files a Replace sent to the
/// Recycle Bin). The caller holds the journal.
fn transfer_batch(
    ops: &FileOps,
    journal: &mut Journal,
    kind: TransferKind,
    files: &[PathBuf],
    target: &str,
    policy: ConflictPolicy,
) -> Result<TransferOutcome, MediaError> {
    let follow = Follow::new(ops.allow, ops.db, ops.thumbs);
    let on_moved = |a: &Path, b: &Path| follow.moved(a, b);
    let done_ops = RefCell::new(Vec::new());
    let record = |op: Op| done_ops.borrow_mut().push(op);
    let t = Transfer::real(&on_moved, &recycle_one, &record, ops.job);
    let dir = Path::new(target);
    let items = match kind {
        TransferKind::Move => transfer::transfer_items(&t, transfer::Kind::Move, files, dir, policy)?,
        TransferKind::Copy => transfer::transfer_items(&t, transfer::Kind::Copy, files, dir, policy)?,
    };
    follow.flush();
    if kind == TransferKind::Copy {
        if let Some(thumbs) = ops.thumbs {
            for item in &items {
                if let FileResult::Done { from, to } = &item.result {
                    if item.folder {
                        thumbs.moved_tree(Path::new(from), Path::new(to), true);
                    } else {
                        thumbs.moved(Path::new(from), Path::new(to), true);
                    }
                }
            }
        }
    }
    let ops_done = done_ops.into_inner();
    let journaled = !ops_done.is_empty();
    let recycled = ops_done.iter().filter(|op| matches!(op, Op::Recycled { .. })).count();
    let verb = if kind == TransferKind::Move { "Moved" } else { "Copied" };
    journal.push(Batch::new(transfer_batch_label(verb, &items, recycled, dir), ops_done));
    Ok(TransferOutcome::new(items, journaled))
}

/// Remembers `target` in the recent targets when the batch placed at least one file. A failure to
/// remember is logged: the files have already moved.
fn remember_target(db: &Mutex<Db>, target: &str, results: &[FileResult]) {
    if !results.iter().any(|r| matches!(r, FileResult::Done { .. })) {
        return;
    }
    let abs = std::path::absolute(target).unwrap_or_else(|_| PathBuf::from(target));
    if let Err(e) = record_recent_target(db, &launch::display(&abs)) {
        eprintln!("lumen: could not remember {target} as a recent target: {e}");
    }
}

fn read_json_setting<T: DeserializeOwned>(db: &Db, key: &str) -> Result<Option<T>, MediaError> {
    let Some(raw) = db.get_setting(key)? else { return Ok(None) };
    match serde_json::from_str(&raw) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            // A damaged setting must not block the feature; it is replaced on the next save.
            eprintln!("lumen: ignoring unreadable setting {key} ({raw}): {e}");
            Ok(None)
        }
    }
}

fn write_json_setting<T: Serialize>(db: &Db, key: &str, value: &T) -> Result<(), MediaError> {
    let raw = serde_json::to_string(value).map_err(|e| MediaError::Io(format!("could not store {key}: {e}")))?;
    db.set_setting(key, &raw)
}

pub(crate) fn get_meta_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    paths: &[String],
) -> Result<HashMap<String, FileMeta>, MediaError> {
    check_all(allow, paths)?;
    lock(db).get_meta(paths)
}

pub(crate) fn set_rating_impl(allow: &AllowList, db: &Mutex<Db>, paths: &[String], stars: u8) -> Result<(), MediaError> {
    let files = stats(allow, paths)?;
    lock(db).set_rating(&files, stars)
}

pub(crate) fn set_rejected_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    paths: &[String],
    rejected: bool,
) -> Result<(), MediaError> {
    let files = stats(allow, paths)?;
    lock(db).set_rejected(&files, rejected)
}

pub(crate) fn add_tag_impl(allow: &AllowList, db: &Mutex<Db>, paths: &[String], name: &str) -> Result<String, MediaError> {
    let files = stats(allow, paths)?;
    lock(db).add_tag(&files, name)
}

pub(crate) fn remove_tag_impl(allow: &AllowList, db: &Mutex<Db>, paths: &[String], name: &str) -> Result<(), MediaError> {
    check_all(allow, paths)?;
    lock(db).remove_tag(paths, name)
}

pub(crate) fn all_tags_impl(db: &Mutex<Db>) -> Result<Vec<TagCount>, MediaError> {
    Ok(lock(db).all_tags()?.into_iter().map(|(name, count)| TagCount { name, count }).collect())
}

/// The tags used in `folder` (its own files), for the grid's tag filter. Reads the database only.
pub(crate) fn folder_tags_impl(db: &Mutex<Db>, folder: &str) -> Result<Vec<TagCount>, MediaError> {
    Ok(lock(db).folder_tags(folder)?.into_iter().map(|(name, count)| TagCount { name, count }).collect())
}

/// Library hits that still exist and are media files; each one becomes viewable.
pub(crate) fn search_library_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    query: &SearchQuery,
) -> Result<SearchResult, MediaError> {
    search_with(allow, db, query, &|p| Path::new(p).exists())
}

/// The database is released before `exists` touches the disk (an offline drive can take seconds
/// per file and must not stall every other command).
fn search_with(
    allow: &AllowList,
    db: &Mutex<Db>,
    query: &SearchQuery,
    exists: &dyn Fn(&str) -> bool,
) -> Result<SearchResult, MediaError> {
    let candidates = lock(db).search_candidates(query)?;
    let hits = filter_hits(candidates, exists);
    let files: Vec<Entry> = hits.paths.iter().filter_map(|p| scan::entry_for(Path::new(p))).collect();
    for e in &files {
        allow.allow_file(PathBuf::from(&e.path));
    }
    Ok(SearchResult { folders: Vec::new(), files, capped: hits.capped, folders_cut: false })
}

/// The folders whose name matches; each one can be renamed, moved and shown with its preview.
/// Folders have no stars or rejects, so a search on those finds none, nor does one without text.
/// `open` is the folder the user searches from.
pub(crate) fn search_folders_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    query: &SearchQuery,
    open: Option<String>,
) -> Result<FolderHits, MediaError> {
    let words = folder_search::words(&query.text);
    if words.is_empty() || query.min_stars.is_some_and(|n| n > 0) || query.rejected || query.unrated {
        return Ok(FolderHits::default());
    }
    // The database is let go before the disk is touched.
    let (known, places) = {
        let db = lock(db);
        let mut places: Vec<String> = db.pinned_folders()?.into_iter().map(|p| p.path).collect();
        places.extend(db.recent_folders(RECENT_ROOTS)?);
        (db.folder_candidates(&words)?, places)
    };
    // A network folder is looked through only when it is the open one: it can take very long.
    let mut roots: Vec<String> = open.into_iter().collect();
    roots.extend(places.into_iter().filter(|p| !crate::start_places::is_remote(Path::new(p))));
    roots.extend(crate::places::known_folders().into_iter().map(|p| p.path));
    let hits = folder_search::find_folders(known, &roots, &words, folder_search::LOOK_TIME, crate::places::available);
    for f in &hits.folders {
        allow.allow_file(PathBuf::from(&f.path));
    }
    Ok(hits)
}

pub(crate) fn move_files_impl(
    ops: &FileOps,
    paths: &[String],
    target: &str,
    policy: ConflictPolicy,
) -> Result<TransferOutcome, MediaError> {
    check_all(ops.allow, paths)?;
    let mut journal = lock(ops.journal);
    let outcome = transfer_batch(ops, &mut journal, TransferKind::Move, &to_paths(paths), target, policy)?;
    remember_target(ops.db, target, &outcome.results);
    fileops::compare::note_conflicts(&outcome.results);
    Ok(outcome)
}

pub(crate) fn copy_files_impl(
    ops: &FileOps,
    paths: &[String],
    target: &str,
    policy: ConflictPolicy,
) -> Result<TransferOutcome, MediaError> {
    check_all(ops.allow, paths)?;
    let mut journal = lock(ops.journal);
    let outcome = transfer_batch(ops, &mut journal, TransferKind::Copy, &to_paths(paths), target, policy)?;
    remember_target(ops.db, target, &outcome.results);
    fileops::compare::note_conflicts(&outcome.results);
    Ok(outcome)
}

/// Renames one file or folder.
pub(crate) fn rename_file_impl(ops: &FileOps, path: &str, new_name: &str) -> Result<FileResult, MediaError> {
    check_allowed(ops.allow, path)?;
    let mut journal = lock(ops.journal);
    let follow = Follow::new(ops.allow, ops.db, ops.thumbs);
    let result = rename::rename_one(Path::new(path), new_name, &|a, b| follow.moved(a, b))?;
    if let FileResult::Done { from, to } = &result {
        let folders = usize::from(Path::new(to).is_dir());
        let ops = vec![Op::Renamed { from: from.into(), to: to.into() }];
        journal.push(Batch::new(batch_label("Renamed", 1, folders, None), ops));
    }
    Ok(result)
}

/// The dialog's preview: a newer call stops an older one that is still running.
pub(crate) fn preview_rename_impl(
    allow: &AllowList,
    paths: &[String],
    template: &str,
    start: u32,
) -> Result<Vec<RenamePreview>, MediaError> {
    check_all(allow, paths)?;
    rename::preview_latest(&to_paths(paths), template, start)
}

pub(crate) fn apply_rename_impl(
    ops: &FileOps,
    paths: &[String],
    template: &str,
    start: u32,
) -> Result<Vec<FileResult>, MediaError> {
    check_all(ops.allow, paths)?;
    let mut journal = lock(ops.journal);
    let follow = Follow::new(ops.allow, ops.db, ops.thumbs);
    let results = rename::apply(&to_paths(paths), template, start, &|a, b| follow.moved(a, b))?;
    follow.flush();
    let done: Vec<Op> = done_pairs(&results).into_iter().map(|(from, to)| Op::Renamed { from, to }).collect();
    let folders = done.iter().filter(|op| matches!(op, Op::Renamed { to, .. } if to.is_dir())).count();
    journal.push(Batch::new(batch_label("Renamed", done.len(), folders, None), done));
    Ok(results)
}

/// Sends files and folders to the Recycle Bin, or with `permanent` deletes them for good (drives
/// without a bin, and Shift+Delete; the UI always asks first). A deleted file is `Recycled`. Recycling is journaled
/// (undo takes the files back out of the bin); a permanent delete is journaled as a batch undo
/// cannot reverse, so Ctrl+Z says so rather than undoing an older batch. Library rows are kept
/// (the next scan marks them missing), so a restored file keeps its ratings and tags.
pub(crate) fn recycle_files_impl(ops: &FileOps, paths: &[String], permanent: bool) -> Result<Vec<FileResult>, MediaError> {
    check_all(ops.allow, paths)?;
    let files = to_paths(paths);
    // Which are folders, for the label ("Moved 2 folders to the Recycle Bin"): looked at before they go.
    let is_folder: Vec<bool> = files.iter().map(|f| std::fs::symlink_metadata(f).is_ok_and(|m| m.is_dir())).collect();
    let mut journal = lock(ops.journal);
    ops.job.total(files.len() as u64, 0);
    let mut done_ops = Vec::new();
    let mut folders = 0;
    let results: Vec<FileResult> = if permanent {
        files
            .iter()
            .zip(&is_folder)
            .map(|(f, &folder)| {
                let from = f.to_string_lossy().into_owned();
                if ops.job.cancelled() {
                    return FileResult::skipped_because(from, CANCELLED);
                }
                ops.job.current(f);
                let r = match remove_permanently(f) {
                    Ok(()) => {
                        done_ops.push(Op::Deleted { path: f.clone() });
                        folders += usize::from(folder);
                        FileResult::Recycled { from }
                    }
                    Err(error) => FileResult::Failed { from, error },
                };
                ops.job.item_done();
                r
            })
            .collect()
    } else {
        files
            .iter()
            .zip(&is_folder)
            .zip(recycle_many(&files, ops.job))
            .map(|((f, &folder), r)| {
                let from = f.to_string_lossy().into_owned();
                match r {
                    Recycled::Done(bin) => {
                        done_ops.push(Op::Recycled { from: f.clone(), bin });
                        folders += usize::from(folder);
                        FileResult::Recycled { from }
                    }
                    Recycled::Failed(error) => FileResult::Failed { from, error },
                    Recycled::Cancelled => FileResult::skipped_because(from, CANCELLED),
                }
            })
            .collect()
    };
    for r in &results {
        if let FileResult::Failed { from, error } = r {
            eprintln!("lumen: could not delete {from}: {error}");
        }
    }
    let what = items_text(done_ops.len(), folders);
    let label = if permanent { format!("Deleted {what} permanently") } else { format!("Moved {what} to the Recycle Bin") };
    journal.push(Batch::new(label, done_ops));
    Ok(results)
}

pub(crate) fn drive_has_recycle_bin_impl(allow: &AllowList, path: &str) -> Result<bool, MediaError> {
    check_allowed(allow, path)?;
    Ok(has_recycle_bin(Path::new(path)))
}

pub(crate) fn undo_file_batch_impl(ops: &FileOps) -> Result<Option<UndoResult>, MediaError> {
    let mut journal = lock(ops.journal);
    let follow = Follow::new(ops.allow, ops.db, ops.thumbs);
    let on_moved = |a: &Path, b: &Path| follow.moved(a, b);
    Ok(journal.undo(&RealExecutor { on_moved: &on_moved, job: ops.job }).map(UndoResult::from))
}

pub(crate) fn redo_file_batch_impl(ops: &FileOps) -> Result<Option<UndoResult>, MediaError> {
    let mut journal = lock(ops.journal);
    let follow = Follow::new(ops.allow, ops.db, ops.thumbs);
    let on_moved = |a: &Path, b: &Path| follow.moved(a, b);
    Ok(journal.redo(&RealExecutor { on_moved: &on_moved, job: ops.job }).map(UndoResult::from))
}

/// The file history, newest first (⋯ → File history…).
pub(crate) fn file_history_impl(journal: &Mutex<Journal>) -> Vec<fileops::journal::HistoryEntry> {
    lock(journal).history()
}

/// The label of the batch Ctrl+Z would undo now (the toast says what an undo will do).
pub(crate) fn next_undo_impl(journal: &Mutex<Journal>) -> Option<String> {
    lock(journal).next_undo().map(str::to_string)
}

pub(crate) fn clipboard_set_impl(
    allow: &AllowList,
    clip: &dyn Clipboard,
    paths: &[String],
    cut: bool,
) -> Result<(), MediaError> {
    check_all(allow, paths)?;
    clip.set(&to_paths(paths), cut)
}

/// Whether `dir` may receive files: the open folder, or a folder listed in it (a folder tile).
fn is_paste_target(allow: &AllowList, dir: &Path) -> bool {
    allow.is_open_folder(dir) || (allow.is_allowed(dir) && dir.is_dir())
}

/// Pastes the clipboard's files and folders into the open folder or one of its folder tiles: a
/// cut (from Lumen or Explorer) moves them and then clears the clipboard once every item is done
/// or skipped; otherwise they are copied. The pasted items come from the user's own clipboard, so
/// only the target is allow-list checked. An empty result means the clipboard held no files.
/// `only` limits the paste to those clipboard files (case-insensitively): the UI re-runs the
/// conflicts of an `ask` paste with the chosen policy without pasting the others a second time.
pub(crate) fn clipboard_paste_impl(
    ops: &FileOps,
    clip: &dyn Clipboard,
    target: &str,
    policy: ConflictPolicy,
    only: Option<&[String]>,
) -> Result<TransferOutcome, MediaError> {
    if !is_paste_target(ops.allow, Path::new(target)) {
        return Err(MediaError::AccessDenied(format!("{target} is not the open folder or a folder in it")));
    }
    let Some((mut files, cut)) = clip.get()? else { return Ok(TransferOutcome::empty()) };
    if let Some(only) = only {
        let wanted: Vec<String> = only.iter().map(|p| p.to_lowercase()).collect();
        files.retain(|f| wanted.contains(&f.to_string_lossy().to_lowercase()));
    }
    if files.is_empty() {
        return Ok(TransferOutcome::empty());
    }
    let mut journal = lock(ops.journal);
    let kind = if cut { TransferKind::Move } else { TransferKind::Copy };
    let outcome = transfer_batch(ops, &mut journal, kind, &files, target, policy)?;
    fileops::compare::note_conflicts(&outcome.results);
    let finished =
        outcome.results.iter().all(|r| matches!(r, FileResult::Done { .. } | FileResult::Skipped { reason: None, .. }));
    if cut && finished {
        if let Err(e) = clip.clear() {
            eprintln!("lumen: pasted the cut files but could not clear the clipboard: {e}");
        }
    }
    Ok(outcome)
}

/// Saves the picture on the clipboard (a screenshot; never when it holds files) as
/// "Pasted image <date> <time>.png" in `target`, the open folder or a folder in it. Journaled as a
/// copy (undo sends it to the Recycle Bin). None when the clipboard has no picture.
pub(crate) fn clipboard_paste_image_impl(ops: &FileOps, target: &str) -> Result<Option<String>, MediaError> {
    let dir = Path::new(target);
    if !is_paste_target(ops.allow, dir) {
        return Err(MediaError::AccessDenied(format!("{target} is not the open folder or a folder in it")));
    }
    let Some(img) = fileops::clip_image::get_image()? else { return Ok(None) };
    save_pasted_image(ops, dir, &img).map(Some)
}

fn save_pasted_image(ops: &FileOps, dir: &Path, img: &image::RgbaImage) -> Result<String, MediaError> {
    let stamp = rename::local_now().ok_or_else(|| MediaError::Io("could not read the local time".into()))?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| MediaError::Io(format!("could not encode the picture: {e}")))?;
    let mut journal = lock(ops.journal);
    let path = crate::edit::output::write_atomic(dir, &dir.join(fileops::clip_image::pasted_name(&stamp)), &png)?;
    ops.allow.allow_file(path.clone());
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    journal.push(Batch::new(format!("Pasted {name}"), vec![Op::Copied { created: path.clone(), bin: None }]));
    Ok(path.to_string_lossy().into_owned())
}

/// "Copy image": the picture (EXIF-oriented, at most 16 384 px a side) and the file itself.
pub(crate) fn clipboard_copy_image_impl(allow: &AllowList, path: &str) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    let img = crate::decode::decode_for_display(Path::new(path), fileops::clip_image::MAX_SIDE)?;
    fileops::clip_image::set_image(&img, &PathBuf::from(path))
}

/// Creates a new folder in `parent` (the open folder or a folder in it): `name`, or "New folder",
/// with ` (2)`, ` (3)`, … when taken. Journaled (undo removes it while it is empty). Returns its path.
pub(crate) fn create_folder_impl(ops: &FileOps, parent: &str, name: Option<&str>) -> Result<String, MediaError> {
    let dir = Path::new(parent);
    if !is_paste_target(ops.allow, dir) {
        return Err(MediaError::AccessDenied(format!("{parent} is not the open folder or a folder in it")));
    }
    let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(NEW_FOLDER);
    rename::check_name(name)?;
    let mut journal = lock(ops.journal);
    let mut path = dir.join(name);
    let mut names = Names::whole(&path);
    for _ in 0..1000 {
        let v = crate::edit::output::verbatim(&path).map_err(|e| crate::edit::output::io_error(e, "create", &path))?;
        match std::fs::create_dir(&v) {
            Ok(()) => {
                ops.allow.allow_file(path.clone());
                let label = format!("Created {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                journal.push(Batch::new(label, vec![Op::CreatedFolder { path: path.clone() }]));
                return Ok(path.to_string_lossy().into_owned());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => path = names.next_free()?,
            Err(e) => return Err(crate::edit::output::io_error(e, "create", &path)),
        }
    }
    Err(MediaError::Io(format!("no free folder name in {parent}")))
}

pub(crate) fn get_recent_targets_impl(db: &Mutex<Db>) -> Result<Vec<String>, MediaError> {
    let mut list: Vec<String> = read_json_setting(&lock(db), SETTING_RECENT_TARGETS)?.unwrap_or_default();
    list.truncate(RECENT_TARGETS_MAX);
    Ok(list)
}

/// Puts `target` first in the recent targets (case-insensitively unique, at most 8).
pub(crate) fn record_recent_target(db: &Mutex<Db>, target: &str) -> Result<(), MediaError> {
    let db = lock(db);
    let mut list: Vec<String> = read_json_setting(&db, SETTING_RECENT_TARGETS)?.unwrap_or_default();
    let key = target.to_lowercase();
    list.retain(|t| t.to_lowercase() != key);
    list.insert(0, target.to_string());
    list.truncate(RECENT_TARGETS_MAX);
    write_json_setting(&db, SETTING_RECENT_TARGETS, &list)
}

pub(crate) fn get_quick_folders_impl(db: &Mutex<Db>) -> Result<Vec<Option<String>>, MediaError> {
    match read_json_setting::<Vec<Option<String>>>(&lock(db), SETTING_QUICK_FOLDERS)? {
        Some(v) if v.len() == QUICK_FOLDER_SLOTS => Ok(v),
        Some(v) => {
            eprintln!("lumen: ignoring stored quick folders with {} slots ({QUICK_FOLDER_SLOTS} expected)", v.len());
            Ok(vec![None; QUICK_FOLDER_SLOTS])
        }
        None => Ok(vec![None; QUICK_FOLDER_SLOTS]),
    }
}

/// Stores the nine quick folders. A newly assigned folder must be a usable move target; a slot
/// left as it was is kept without a check, so an unplugged drive does not block other changes.
pub(crate) fn set_quick_folders_impl(db: &Mutex<Db>, folders: &[Option<String>]) -> Result<(), MediaError> {
    if folders.len() != QUICK_FOLDER_SLOTS {
        return Err(MediaError::Unsupported(format!(
            "quick folders: {} slots given, {QUICK_FOLDER_SLOTS} expected",
            folders.len()
        )));
    }
    let stored = get_quick_folders_impl(db)?;
    let mut slots = Vec::with_capacity(QUICK_FOLDER_SLOTS);
    for (new, old) in folders.iter().zip(&stored) {
        slots.push(match (new, old) {
            (None, _) => None,
            (Some(f), Some(o)) if f.to_lowercase() == o.to_lowercase() => Some(f.clone()),
            (Some(f), _) => Some(launch::display(&validate_target_dir(Path::new(f))?)),
        });
    }
    write_json_setting(&lock(db), SETTING_QUICK_FOLDERS, &slots)
}

pub(crate) fn get_viewer_prefs_impl(db: &Mutex<Db>) -> Result<ViewerPrefs, MediaError> {
    let next_after_rating = match lock(db).get_setting(SETTING_NEXT_AFTER_RATING)?.as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => {
            eprintln!("lumen: ignoring unreadable setting {SETTING_NEXT_AFTER_RATING} ({other})");
            false
        }
    };
    Ok(ViewerPrefs { next_after_rating })
}

pub(crate) fn set_viewer_prefs_impl(db: &Mutex<Db>, prefs: &ViewerPrefs) -> Result<(), MediaError> {
    let value = if prefs.next_after_rating { "true" } else { "false" };
    lock(db).set_setting(SETTING_NEXT_AFTER_RATING, value)
}

/// Whether Delete asks before moving files to the Recycle Bin (on unless turned off). Permanent
/// deletes always ask.
pub(crate) fn get_confirm_recycle_impl(db: &Mutex<Db>) -> Result<bool, MediaError> {
    Ok(lock(db).get_setting(SETTING_CONFIRM_RECYCLE)?.as_deref() != Some("false"))
}

pub(crate) fn set_confirm_recycle_impl(db: &Mutex<Db>, confirm: bool) -> Result<(), MediaError> {
    lock(db).set_setting(SETTING_CONFIRM_RECYCLE, if confirm { "true" } else { "false" })
}

/// Runs a file operation as a job: progress as `file-job` events, Cancel by its id.
async fn file_job<T, F>(app: &AppHandle, label: String, f: F) -> Result<T, MediaError>
where
    T: Send + 'static,
    F: FnOnce(&FileOps) -> Result<T, MediaError> + Send + 'static,
{
    use tauri::Emitter;
    blocking(app, move |app, st| {
        let emitter = app.clone();
        let job = Job::start(label, move |ev| {
            if let Err(e) = emitter.emit(EVENT_FILE_JOB, ev) {
                eprintln!("lumen: could not send file progress: {e}");
            }
        });
        let ops = FileOps { allow: &st.allow, db: &st.db, journal: &st.journal, thumbs: Some(&st.cache), job: &job };
        f(&ops)
    })
    .await
}

/// "Copying to Ferie": the job's label for a move or copy into `target`.
fn transfer_label(verb: &str, target: &str) -> String {
    let p = Path::new(target);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| launch::display(p));
    format!("{verb} to {name}")
}

#[tauri::command]
pub async fn get_meta(app: AppHandle, paths: Vec<String>) -> Result<HashMap<String, FileMeta>, MediaError> {
    blocking(&app, move |_, st| get_meta_impl(&st.allow, &st.db, &paths)).await
}

#[tauri::command]
pub async fn set_rating(app: AppHandle, paths: Vec<String>, stars: u8) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_rating_impl(&st.allow, &st.db, &paths, stars)).await
}

#[tauri::command]
pub async fn set_rejected(app: AppHandle, paths: Vec<String>, rejected: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_rejected_impl(&st.allow, &st.db, &paths, rejected)).await
}

#[tauri::command]
pub async fn add_tag(app: AppHandle, paths: Vec<String>, name: String) -> Result<String, MediaError> {
    blocking(&app, move |_, st| add_tag_impl(&st.allow, &st.db, &paths, &name)).await
}

#[tauri::command]
pub async fn remove_tag(app: AppHandle, paths: Vec<String>, name: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| remove_tag_impl(&st.allow, &st.db, &paths, &name)).await
}

#[tauri::command]
pub async fn all_tags(app: AppHandle) -> Result<Vec<TagCount>, MediaError> {
    blocking(&app, |_, st| all_tags_impl(&st.db)).await
}

#[tauri::command]
pub async fn folder_tags(app: AppHandle, folder: String) -> Result<Vec<TagCount>, MediaError> {
    blocking(&app, move |_, st| folder_tags_impl(&st.db, &folder)).await
}

#[tauri::command]
pub async fn search_library(app: AppHandle, query: SearchQuery, folder: Option<String>) -> Result<SearchResult, MediaError> {
    blocking(&app, move |_, st| {
        let files = search_library_impl(&st.allow, &st.db, &query)?;
        let hits = search_folders_impl(&st.allow, &st.db, &query, folder)?;
        Ok(SearchResult { folders: hits.folders, folders_cut: hits.cut, ..files })
    })
    .await
}

#[tauri::command]
pub async fn move_files(
    app: AppHandle,
    paths: Vec<String>,
    target: String,
    policy: ConflictPolicy,
) -> Result<TransferOutcome, MediaError> {
    let label = transfer_label("Moving", &target);
    file_job(&app, label, move |ops| move_files_impl(ops, &paths, &target, policy)).await
}

#[tauri::command]
pub async fn copy_files(
    app: AppHandle,
    paths: Vec<String>,
    target: String,
    policy: ConflictPolicy,
) -> Result<TransferOutcome, MediaError> {
    let label = transfer_label("Copying", &target);
    file_job(&app, label, move |ops| copy_files_impl(ops, &paths, &target, policy)).await
}

#[tauri::command]
pub async fn rename_file(app: AppHandle, path: String, new_name: String) -> Result<FileResult, MediaError> {
    file_job(&app, "Renaming".into(), move |ops| rename_file_impl(ops, &path, &new_name)).await
}

#[tauri::command]
pub async fn preview_rename(
    app: AppHandle,
    paths: Vec<String>,
    template: String,
    start: u32,
) -> Result<Vec<RenamePreview>, MediaError> {
    blocking(&app, move |_, st| preview_rename_impl(&st.allow, &paths, &template, start)).await
}

#[tauri::command]
pub async fn apply_rename(
    app: AppHandle,
    paths: Vec<String>,
    template: String,
    start: u32,
) -> Result<Vec<FileResult>, MediaError> {
    file_job(&app, "Renaming".into(), move |ops| apply_rename_impl(ops, &paths, &template, start)).await
}

#[tauri::command]
pub async fn recycle_files(app: AppHandle, paths: Vec<String>, permanent: bool) -> Result<Vec<FileResult>, MediaError> {
    let label = if permanent { "Deleting" } else { "Moving to the Recycle Bin" };
    file_job(&app, label.into(), move |ops| recycle_files_impl(ops, &paths, permanent)).await
}

#[tauri::command]
pub async fn drive_has_recycle_bin(app: AppHandle, path: String) -> Result<bool, MediaError> {
    blocking(&app, move |_, st| drive_has_recycle_bin_impl(&st.allow, &path)).await
}

#[tauri::command]
pub async fn undo_file_batch(app: AppHandle) -> Result<Option<UndoResult>, MediaError> {
    file_job(&app, "Undoing".into(), undo_file_batch_impl).await
}

#[tauri::command]
pub async fn redo_file_batch(app: AppHandle) -> Result<Option<UndoResult>, MediaError> {
    file_job(&app, "Redoing".into(), redo_file_batch_impl).await
}

#[tauri::command]
pub async fn file_history(app: AppHandle) -> Result<Vec<fileops::journal::HistoryEntry>, MediaError> {
    blocking(&app, |_, st| Ok(file_history_impl(&st.journal))).await
}

#[tauri::command]
pub async fn next_undo(app: AppHandle) -> Result<Option<String>, MediaError> {
    blocking(&app, |_, st| Ok(next_undo_impl(&st.journal))).await
}

/// Both sides of a conflict a batch just reported: sizes, dates, picture sizes, same bytes.
#[tauri::command]
pub async fn compare_conflict(app: AppHandle, from: String, existing: String) -> Result<fileops::compare::Comparison, MediaError> {
    blocking(&app, move |_, _| fileops::compare::compare(&from, &existing)).await
}

/// Stops the file job `id` (progress events carry it); false when it already ended.
#[tauri::command]
pub async fn cancel_file_job(id: u64) -> Result<bool, MediaError> {
    Ok(jobs::cancel(id))
}

#[tauri::command]
pub async fn clipboard_set(app: AppHandle, paths: Vec<String>, cut: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| clipboard_set_impl(&st.allow, &SystemClipboard, &paths, cut)).await
}

#[tauri::command]
pub async fn clipboard_paste(
    app: AppHandle,
    target: String,
    policy: ConflictPolicy,
    only: Option<Vec<String>>,
) -> Result<TransferOutcome, MediaError> {
    let label = transfer_label("Pasting", &target);
    file_job(&app, label, move |ops| clipboard_paste_impl(ops, &SystemClipboard, &target, policy, only.as_deref())).await
}

#[tauri::command]
pub async fn clipboard_paste_image(app: AppHandle, target: String) -> Result<Option<String>, MediaError> {
    file_job(&app, "Pasting a picture".into(), move |ops| clipboard_paste_image_impl(ops, &target)).await
}

#[tauri::command]
pub async fn clipboard_copy_image(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| clipboard_copy_image_impl(&st.allow, &path)).await
}

#[tauri::command]
pub async fn create_folder(app: AppHandle, parent: String, name: Option<String>) -> Result<String, MediaError> {
    file_job(&app, "Creating a folder".into(), move |ops| create_folder_impl(ops, &parent, name.as_deref())).await
}

#[tauri::command]
pub async fn get_quick_folders(app: AppHandle) -> Result<Vec<Option<String>>, MediaError> {
    blocking(&app, |_, st| get_quick_folders_impl(&st.db)).await
}

#[tauri::command]
pub async fn set_quick_folders(app: AppHandle, folders: Vec<Option<String>>) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_quick_folders_impl(&st.db, &folders)).await
}

#[tauri::command]
pub async fn get_recent_targets(app: AppHandle) -> Result<Vec<String>, MediaError> {
    blocking(&app, |_, st| get_recent_targets_impl(&st.db)).await
}

#[tauri::command]
pub async fn get_viewer_prefs(app: AppHandle) -> Result<ViewerPrefs, MediaError> {
    blocking(&app, |_, st| get_viewer_prefs_impl(&st.db)).await
}

#[tauri::command]
pub async fn set_viewer_prefs(app: AppHandle, prefs: ViewerPrefs) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_viewer_prefs_impl(&st.db, &prefs)).await
}

#[tauri::command]
pub async fn get_confirm_recycle(app: AppHandle) -> Result<bool, MediaError> {
    blocking(&app, |_, st| get_confirm_recycle_impl(&st.db)).await
}

#[tauri::command]
pub async fn set_confirm_recycle(app: AppHandle, confirm: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_confirm_recycle_impl(&st.db, confirm)).await
}

/// The modifier keys held right now (read from the keyboard itself, so it works while another
/// program, such as Explorer during its drag, has the focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DragKeys {
    pub shift: bool,
    pub ctrl: bool,
}

fn drag_keys() -> DragKeys {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
    // SAFETY: plain reads of the keyboard state.
    unsafe { DragKeys { shift: GetAsyncKeyState(VK_SHIFT.0 as i32) < 0, ctrl: GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 } }
}

/// Files dropped from another program (Explorer): where, and the keys held at the drop.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileDrop {
    pub paths: Vec<String>,
    /// Physical pixels in the window.
    pub x: f64,
    pub y: f64,
    pub shift: bool,
    pub ctrl: bool,
    /// What the drop opens where it cannot be a move or copy (the viewer, the start screen): the
    /// first item, a folder or a file in its folder.
    pub open: Option<launch::LaunchTarget>,
}

/// The keys last sent during a drag (bit 0 shift, bit 1 ctrl; 255 = none sent yet).
static LAST_DRAG_KEYS: AtomicU8 = AtomicU8::new(u8::MAX);

/// Native drags over the window. Lumen gets no key events while Explorer has the focus during
/// its drag, so the keys are read here: on enter and whenever they change (`file-drag-keys`, for
/// "Move here" / "Copy here"), and at the drop (`file-drop`). Only the paths of a real native drop
/// are allowed (the frontend cannot widen the allow list itself).
pub fn on_drag_drop(app: &AppHandle, allow: &AllowList, event: &tauri::DragDropEvent) {
    use tauri::Emitter;
    let send_keys = |force: bool| {
        let k = drag_keys();
        let bits = u8::from(k.shift) | (u8::from(k.ctrl) << 1);
        if LAST_DRAG_KEYS.swap(bits, Ordering::Relaxed) != bits || force {
            if let Err(e) = app.emit(EVENT_DRAG_KEYS, k) {
                eprintln!("lumen: could not send the drag keys: {e}");
            }
        }
    };
    match event {
        tauri::DragDropEvent::Enter { .. } => send_keys(true),
        tauri::DragDropEvent::Over { .. } => send_keys(false),
        tauri::DragDropEvent::Drop { paths, position } => {
            let k = drag_keys();
            for p in paths {
                allow.allow_file(p.clone());
            }
            let drop = FileDrop {
                paths: paths.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
                x: position.x,
                y: position.y,
                shift: k.shift,
                ctrl: k.ctrl,
                open: paths.first().and_then(|p| launch::target_for(&p.to_string_lossy())),
            };
            if let Err(e) = app.emit(EVENT_FILE_DROP, drop) {
                eprintln!("lumen: could not send the dropped files: {e}");
            }
            LAST_DRAG_KEYS.store(u8::MAX, Ordering::Relaxed);
        }
        _ => LAST_DRAG_KEYS.store(u8::MAX, Ordering::Relaxed),
    }
}

/// The paths Properties may show: files and folders of the open folder, and the open folder
/// itself (the blank-area menu's Properties).
pub(crate) fn properties_paths_impl(allow: &AllowList, paths: &[String]) -> Result<Vec<PathBuf>, MediaError> {
    for p in paths {
        if !allow.is_open_folder(Path::new(p)) {
            check_allowed(allow, p)?;
        }
    }
    Ok(to_paths(paths))
}

/// Opens Windows' Properties of the files (several at once in one sheet, as Explorer does).
#[tauri::command]
pub async fn show_properties(app: AppHandle, paths: Vec<String>) -> Result<(), MediaError> {
    use tauri::Manager;
    let files: Vec<PathBuf> = blocking(&app, move |_, st| properties_paths_impl(&st.allow, &paths)).await?;
    let window = app.get_webview_window("main").ok_or_else(|| MediaError::Io("the main window is not available".into()))?;
    let hwnd = window.hwnd().map_err(|e| MediaError::Io(format!("no window handle: {e}")))?.0 as isize;
    run_on_main(&app, move || fileops::shell::show_properties(hwnd, &files)).await
}

/// Windows' "Open with" for one file.
#[tauri::command]
pub async fn open_with(app: AppHandle, path: String) -> Result<(), MediaError> {
    use tauri::Manager;
    let file = blocking(&app, move |_, st| check_allowed(&st.allow, &path).map(|()| PathBuf::from(path))).await?;
    let window = app.get_webview_window("main").ok_or_else(|| MediaError::Io("the main window is not available".into()))?;
    let hwnd = window.hwnd().map_err(|e| MediaError::Io(format!("no window handle: {e}")))?.0 as isize;
    run_on_main(&app, move || fileops::shell::open_with(hwnd, &file)).await
}

/// Runs `f` on the window's thread (shell dialogs want it) and waits for its result.
async fn run_on_main<F>(app: &AppHandle, f: F) -> Result<(), MediaError>
where
    F: FnOnce() -> Result<(), MediaError> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        if tx.send(f()).is_err() {
            eprintln!("lumen: a shell dialog finished after its command was dropped");
        }
    })
    .map_err(|e| MediaError::Io(format!("could not reach the window thread: {e}")))?;
    tauri::async_runtime::spawn_blocking(move || rx.recv())
        .await
        .map_err(|e| MediaError::Io(format!("background task failed: {e}")))?
        .map_err(|_| MediaError::Io("the shell dialog ended unexpectedly".to_string()))?
}

/// Subfolder (next to the file) that `Ctrl+E` screenshots are saved in.
pub const SCREENSHOT_SUBFOLDER: &str = "Screenshots";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const MAX_SCREENSHOT_BYTES: usize = 256 * 1024 * 1024;

/// Saves a PNG the viewer captured from `source` (a video frame or the visible part of an image) as
/// `<folder>\Screenshots\<name>[ <label>].png`; a taken name gets ` (2)`, ` (3)`, … `label` is the
/// video time (digits, dots and dashes only). Returns the path written.
pub(crate) fn save_screenshot_impl(allow: &AllowList, source: &str, label: &str, png: &[u8]) -> Result<String, MediaError> {
    check_allowed(allow, source)?;
    if !png.starts_with(PNG_MAGIC) || png.len() > MAX_SCREENSHOT_BYTES {
        return Err(MediaError::Unsupported("screenshot: not a PNG image".into()));
    }
    if label.len() > 24 || !label.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
        return Err(MediaError::Unsupported(format!("screenshot: bad label {label:?}")));
    }
    let source = Path::new(source);
    let folder = source.parent().ok_or_else(|| MediaError::NotFound(format!("{} has no folder", source.display())))?;
    let mut name = source.file_stem().unwrap_or_default().to_os_string();
    if !label.is_empty() {
        name.push(" ");
        name.push(label);
    }
    name.push(".png");
    let dir = folder.join(SCREENSHOT_SUBFOLDER);
    let written = crate::edit::output::write_atomic(&dir, &dir.join(name), png)?;
    Ok(written.to_string_lossy().into_owned())
}

/// Raw-body command: the PNG is the request body, `x-path` (percent-encoded) and `x-label` are headers.
#[tauri::command]
pub async fn save_screenshot(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, MediaError> {
    let bad = |what: &str| MediaError::Unsupported(format!("screenshot: {what}"));
    let tauri::ipc::InvokeBody::Raw(png) = request.body() else { return Err(bad("no image data")) };
    let png = png.clone();
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let path = header("x-path").ok_or_else(|| bad("no path"))?;
    let path = percent_encoding::percent_decode_str(&path).decode_utf8().map_err(|_| bad("bad path"))?.into_owned();
    let label = header("x-label").unwrap_or_default();
    blocking(&app, move |_, st| save_screenshot_impl(&st.allow, &path, &label, &png)).await
}

/// Starts a Windows drag of `paths` out of the window (the mouse button is still down) and
/// resolves when the files were dropped somewhere or the drag was cancelled.
#[tauri::command]
pub async fn drag_out(app: AppHandle, paths: Vec<String>) -> Result<fileops::drag_out::DragResult, MediaError> {
    use tauri::Manager;
    let files: Vec<PathBuf> = blocking(&app, move |_, st| {
        paths.iter().try_for_each(|p| check_allowed(&st.allow, p))?;
        Ok(paths.iter().map(PathBuf::from).collect())
    })
    .await?;
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| MediaError::Io("the main window is not available".to_string()))?;
    let hwnd = window.hwnd().map_err(|e| MediaError::Io(format!("no window handle: {e}")))?.0 as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    // The drag runs its own message loop on the window's thread, as Windows requires.
    app.run_on_main_thread(move || {
        let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut std::ffi::c_void);
        if tx.send(fileops::drag_out::drag_files(hwnd, &files)).is_err() {
            eprintln!("lumen: the drag finished after its command was dropped");
        }
    })
    .map_err(|e| MediaError::Io(format!("could not start the drag: {e}")))?;
    tauri::async_runtime::spawn_blocking(move || rx.recv())
        .await
        .map_err(|e| MediaError::Io(format!("background task failed: {e}")))?
        .map_err(|_| MediaError::Io("the drag ended unexpectedly".to_string()))?
}

const SETTING_PRIVATE_WINDOW: &str = "window.private";
const SETTING_SHOW_HIDDEN: &str = "view.show_hidden";

fn stat_of(path: &str) -> Result<(u64, i64), MediaError> {
    let md = std::fs::metadata(path)?;
    Ok((md.len(), scan::modified_ms(&md)))
}

/// The duplicate search running now; a new search or Cancel stops it.
static DUPLICATE_SEARCH: Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DuplicateProgress {
    done: usize,
    total: usize,
}

/// Duplicate photos in the open folder (and its subfolders with `recursive`). Every file in the
/// result may then be shown and recycled.
#[tauri::command]
pub async fn find_duplicates(app: AppHandle, folder: String, recursive: bool) -> Result<crate::duplicates::DupReport, MediaError> {
    use tauri::Emitter;
    blocking(&app, move |app, st| {
        if !st.allow.is_open_folder(Path::new(&folder)) {
            return Err(MediaError::AccessDenied(format!("{folder} is not the open folder")));
        }
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(older) = lock(&DUPLICATE_SEARCH).replace(cancel.clone()) {
            older.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let progress = |done: usize, total: usize| {
            if let Err(e) = app.emit("duplicates-progress", DuplicateProgress { done, total }) {
                eprintln!("lumen: could not emit duplicate progress: {e}");
            }
        };
        let result = crate::duplicates::find_duplicates(Path::new(&folder), recursive, &st.cache, crate::edit::available_threads(), &cancel, &progress);
        let mut running = lock(&DUPLICATE_SEARCH);
        if running.as_ref().is_some_and(|c| std::sync::Arc::ptr_eq(c, &cancel)) {
            *running = None;
        }
        drop(running);
        let report = match result {
            Ok(r) => r,
            Err(crate::transcode::TranscodeError::Cancelled) => return Err(MediaError::Io("cancelled".into())),
            Err(crate::transcode::TranscodeError::Failed(e)) => return Err(e),
        };
        for f in report.groups.iter().flat_map(|g| &g.files) {
            st.allow.allow_file(PathBuf::from(&f.path));
        }
        Ok(report)
    })
    .await
}

#[tauri::command]
pub async fn cancel_duplicates() -> Result<(), MediaError> {
    if let Some(c) = lock(&DUPLICATE_SEARCH).as_ref() {
        c.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

/// Codecs, size, frame rate, bit rates and HDR of a video (the player's info panel).
#[tauri::command]
pub async fn video_info(app: AppHandle, path: String) -> Result<crate::video_info::VideoInfo, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        crate::video_info::video_info(Path::new(&path))
    })
    .await
}

/// Camera, lens, exposure, date and place of a photo (the viewer's info panel).
#[tauri::command]
pub async fn photo_info(app: AppHandle, path: String) -> Result<crate::photo_info::PhotoInfo, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        crate::photo_info::photo_info(Path::new(&path))
    })
    .await
}

/// Where a video was left (movie mode's "resume"); `None` when it was not, or it changed since.
#[tauri::command]
pub async fn get_position(app: AppHandle, path: String) -> Result<Option<f64>, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let (size, modified) = stat_of(&path)?;
        lock(&st.db).position(&path, size, modified)
    })
    .await
}

#[tauri::command]
pub async fn set_position(app: AppHandle, path: String, position: f64, duration: f64) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let (size, modified) = stat_of(&path)?;
        lock(&st.db).set_position(&path, size, modified, position, duration)
    })
    .await
}

/// Films left partway, for the start screen. Each may then be shown there (its frame) and opened.
#[tauri::command]
pub async fn continue_watching(app: AppHandle) -> Result<Vec<crate::movie::ContinueItem>, MediaError> {
    blocking(&app, move |_, st| {
        let rows = crate::movie::unfinished(&lock(&st.db))?;
        let items = crate::movie::continue_list(rows);
        for i in &items {
            st.allow.allow_file(PathBuf::from(&i.path));
        }
        Ok(items)
    })
    .await
}

/// Takes a film off the start screen: it starts from the beginning next time.
#[tauri::command]
pub async fn forget_position(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| lock(&st.db).forget_position(&path)).await
}

/// A video's subtitle files (SRT, ASS, WebVTT), next to it or in its Subs folder. Allows them to be read.
#[tauri::command]
pub async fn find_subtitles(app: AppHandle, path: String) -> Result<Vec<crate::movie::Subtitle>, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let subs = crate::movie::find_subtitles(Path::new(&path))?;
        for s in &subs {
            st.allow.allow_file(PathBuf::from(&s.path));
        }
        Ok(subs)
    })
    .await
}

/// A subtitle file as WebVTT (SRT and ASS are converted).
#[tauri::command]
pub async fn read_subtitles(app: AppHandle, path: String) -> Result<String, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        crate::movie::read_subtitles(Path::new(&path))
    })
    .await
}

/// Opens Windows' Default apps page on Lumen (registered by the installer), where one click makes
/// Lumen the default for all its file types. Windows does not let programs set this themselves.
#[tauri::command]
pub async fn open_default_apps() -> Result<(), MediaError> {
    std::process::Command::new("explorer.exe")
        .arg("ms-settings:defaultapps?registeredAppUser=Lumen")
        .spawn()
        .map(|_| ())
        .map_err(|e| MediaError::Io(format!("could not open Windows settings: {e}")))
}

/// Reads the "Hidden" toggle into the scanner (on unless turned off).
pub(crate) fn load_show_hidden(db: &Mutex<Db>) -> Result<bool, MediaError> {
    let show = lock(db).get_setting(SETTING_SHOW_HIDDEN)?.as_deref() != Some("false");
    scan::set_show_hidden(show);
    Ok(show)
}

#[tauri::command]
pub async fn get_show_hidden(app: AppHandle) -> Result<bool, MediaError> {
    blocking(&app, |_, st| load_show_hidden(&st.db)).await
}

/// Lists hidden files and folders or not; the app reloads the open folder after.
#[tauri::command]
pub async fn set_show_hidden(app: AppHandle, show: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        lock(&st.db).set_setting(SETTING_SHOW_HIDDEN, if show { "true" } else { "false" })?;
        scan::set_show_hidden(show);
        Ok(())
    })
    .await
}

pub(crate) fn get_private_window_impl(db: &Mutex<Db>) -> Result<bool, MediaError> {
    Ok(lock(db).get_setting(SETTING_PRIVATE_WINDOW)?.as_deref() == Some("true"))
}

/// Hides (or shows) the window's content from screenshots, screen recording and screen sharing:
/// other programs capture a black window. What is on the physical screen is unchanged.
pub(crate) fn apply_private_window(app: &AppHandle, enabled: bool) -> Result<(), MediaError> {
    use tauri::Manager;
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| MediaError::Io("the main window is not available".to_string()))?;
    window
        .set_content_protected(enabled)
        .map_err(|e| MediaError::Io(format!("could not change window capture protection: {e}")))
}

#[tauri::command]
pub async fn get_private_window(app: AppHandle) -> Result<bool, MediaError> {
    blocking(&app, |_, st| get_private_window_impl(&st.db)).await
}

/// Applies the protection first, then remembers it: a setting that says "private" is never stored
/// for a window that is still capturable.
#[tauri::command]
pub async fn set_private_window(app: AppHandle, enabled: bool) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        apply_private_window(app, enabled)?;
        lock(&st.db).set_setting(SETTING_PRIVATE_WINDOW, if enabled { "true" } else { "false" })
    })
    .await
}

pub const EVENT_VIDEO_PROGRESS: &str = "video-progress";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoProgressPayload {
    pub path: String,
    /// 0–100.
    pub percent: u8,
}

/// Converts a video the webview cannot play to an MP4 copy in Lumen's cache (served by the
/// `video` route). Returns when the copy exists; sends `video-progress` while converting.
#[tauri::command]
pub async fn prepare_video(app: AppHandle, path: String) -> Result<(), MediaError> {
    use tauri::{Emitter, Manager};
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        let videos = app.state::<crate::protocol::ProtocolState>().videos.clone();
        let last = std::sync::atomic::AtomicU8::new(u8::MAX);
        videos.prepare(Path::new(&path), &|fraction| {
            let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
            if last.swap(percent, std::sync::atomic::Ordering::Relaxed) == percent {
                return;
            }
            if let Err(e) = app.emit(EVENT_VIDEO_PROGRESS, VideoProgressPayload { path: path.clone(), percent }) {
                eprintln!("lumen: could not emit video progress: {e}");
            }
        })
    })
    .await
}

/// Stops a conversion of `path` that is waiting or running (the viewer moved on).
#[tauri::command]
pub async fn cancel_video(app: AppHandle, path: String) -> Result<(), MediaError> {
    use tauri::Manager;
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        app.state::<crate::protocol::ProtocolState>().videos.cancel(Path::new(&path));
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_window_setting_defaults_to_off() {
        let db = Mutex::new(Db::open_in_memory().unwrap());
        assert!(!get_private_window_impl(&db).unwrap());
        lock(&db).set_setting(SETTING_PRIVATE_WINDOW, "true").unwrap();
        assert!(get_private_window_impl(&db).unwrap());
    }

    #[test]
    fn screenshot_goes_to_a_subfolder_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Ferie æøå.mp4");
        fs::write(&video, b"v").unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let png = [PNG_MAGIC, b"rest"].concat();
        let v = video.to_string_lossy().into_owned();

        let first = save_screenshot_impl(&allow, &v, "00-01-23.456", &png).unwrap();
        assert_eq!(Path::new(&first), dir.path().join("Screenshots").join("Ferie æøå 00-01-23.456.png"));
        let second = save_screenshot_impl(&allow, &v, "00-01-23.456", &png).unwrap();
        assert!(second.ends_with("Ferie æøå 00-01-23.456 (2).png"), "{second}");
        let plain = save_screenshot_impl(&allow, &v, "", &png).unwrap();
        assert!(plain.ends_with("Ferie æøå.png"), "{plain}");
        assert_eq!(fs::read(&first).unwrap(), png);
        assert_eq!(fs::read(&video).unwrap(), b"v");

        // Not a PNG, a label that could escape the folder, a file outside the open folder.
        assert!(save_screenshot_impl(&allow, &v, "", b"GIF89a").is_err());
        assert!(save_screenshot_impl(&allow, &v, "../x", &png).is_err());
        let outside = tempfile::tempdir().unwrap().path().join("x.mp4");
        assert!(matches!(
            save_screenshot_impl(&allow, &outside.to_string_lossy(), "", &png),
            Err(MediaError::AccessDenied(_))
        ));
    }
    use crate::edit::recipe::Recipe;
    use std::cell::RefCell;
    use std::fs;

    fn db() -> Mutex<Db> {
        Mutex::new(Db::open_in_memory().unwrap())
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn denied<T: std::fmt::Debug>(r: Result<T, MediaError>) -> bool {
        matches!(r, Err(MediaError::AccessDenied(_)))
    }

    #[derive(Default)]
    struct FakeClipboard {
        content: RefCell<Option<(Vec<PathBuf>, bool)>>,
    }

    impl Clipboard for FakeClipboard {
        fn set(&self, paths: &[PathBuf], cut: bool) -> Result<(), MediaError> {
            *self.content.borrow_mut() = Some((paths.to_vec(), cut));
            Ok(())
        }
        fn get(&self) -> Result<Option<(Vec<PathBuf>, bool)>, MediaError> {
            Ok(self.content.borrow().clone())
        }
        fn clear(&self) -> Result<(), MediaError> {
            *self.content.borrow_mut() = None;
            Ok(())
        }
    }

    #[test]
    fn every_command_rejects_paths_outside_allow_list() {
        let dir = tempfile::tempdir().unwrap();
        let outside_file = dir.path().join("a.jpg");
        fs::write(&outside_file, b"x").unwrap();
        let target = tempfile::tempdir().unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        let p = vec![s(&outside_file)];
        let t = s(target.path());
        let clip = FakeClipboard::default();
        assert!(denied(get_meta_impl(&allow, &db, &p)));
        assert!(denied(set_rating_impl(&allow, &db, &p, 3)));
        assert!(denied(set_rejected_impl(&allow, &db, &p, true)));
        assert!(denied(add_tag_impl(&allow, &db, &p, "x")));
        assert!(denied(remove_tag_impl(&allow, &db, &p, "x")));
        assert!(denied(move_files_impl(&ops, &p, &t, ConflictPolicy::Ask)));
        assert!(denied(copy_files_impl(&ops, &p, &t, ConflictPolicy::Ask)));
        assert!(denied(rename_file_impl(&ops, &p[0], "b.jpg")));
        assert!(denied(preview_rename_impl(&allow, &p, "{name}", 1)));
        assert!(denied(apply_rename_impl(&ops, &p, "z{nr}", 1)));
        assert!(denied(recycle_files_impl(&ops, &p, false)));
        assert!(denied(recycle_files_impl(&ops, &p, true)));
        assert!(denied(drive_has_recycle_bin_impl(&allow, &p[0])));
        assert!(denied(clipboard_set_impl(&allow, &clip, &p, true)));
        // Paste: the target must be the open folder.
        clip.set(std::slice::from_ref(&outside_file), false).unwrap();
        assert!(denied(clipboard_paste_impl(&ops, &clip, &t, ConflictPolicy::Ask, None)));
        assert!(outside_file.exists());
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 0);
        assert!(lock(&db).all_tags().unwrap().is_empty());
        assert!(!lock(&journal).can_undo());
    }

    #[test]
    fn move_updates_metadata_and_edits() {
        let src = tempfile::tempdir().unwrap();
        let dest_root = tempfile::tempdir().unwrap();
        let dest = dest_root.path().join("Ferie");
        fs::create_dir(&dest).unwrap();
        let file = src.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(src.path().to_path_buf());
        let old = s(&file);
        set_rating_impl(&allow, &db, std::slice::from_ref(&old), 4).unwrap();
        add_tag_impl(&allow, &db, std::slice::from_ref(&old), "Sommer").unwrap();
        let st = file_stat(Path::new(&old)).unwrap();
        let (size, modified) = (st.size, st.modified_ms);
        lock(&db).save_edit(&old, size, modified, &Recipe { rotate: 90, ..Recipe::default() }).unwrap();
        // The stored row has the file identity.
        let vol: Option<i64> = lock(&db).conn.query_row("SELECT volume_serial FROM files", [], |r| r.get(0)).unwrap();
        assert!(vol.is_some());

        let results =
            move_files_impl(&ops, std::slice::from_ref(&old), &s(&dest), ConflictPolicy::Ask).unwrap().results;
        let new = s(&dest.join("a.jpg"));
        assert_eq!(results, vec![FileResult::Done { from: old.clone(), to: new.clone() }]);
        assert!(!file.exists());
        // The moved file stays viewable and its metadata followed it.
        assert!(allow.is_allowed(Path::new(&new)));
        let meta = get_meta_impl(&allow, &db, &[old.clone(), new.clone()]).unwrap();
        assert_eq!(meta.len(), 1);
        assert_eq!((meta[&new].stars, meta[&new].tags.clone()), (4, vec!["Sommer".to_string()]));
        let (edits, _) = lock(&db).get_edits(&[(new.clone(), size, modified)]).unwrap();
        assert!(edits.contains_key(&new));
        assert_eq!(get_recent_targets_impl(&db).unwrap(), vec![s(&dest)]);

        // Exactly one batch, labelled for the toast; undo puts the file and its metadata back.
        let report = undo_file_batch_impl(&ops).unwrap().unwrap();
        assert_eq!(report.label, "Moved 1 file to Ferie");
        assert_eq!((report.done, report.skipped.len()), (1, 0));
        assert!(file.exists());
        assert_eq!(get_meta_impl(&allow, &db, std::slice::from_ref(&old)).unwrap()[&old].stars, 4);
        assert!(undo_file_batch_impl(&ops).unwrap().is_none());
        let report = redo_file_batch_impl(&ops).unwrap().unwrap();
        assert_eq!(report.done, 1);
        assert!(dest.join("a.jpg").exists());
    }

    #[test]
    fn copy_and_rename_push_labelled_batches() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let (a, b) = (src.path().join("a.jpg"), src.path().join("b.jpg"));
        fs::write(&a, b"x").unwrap();
        fs::write(&b, b"y").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(src.path().to_path_buf());
        let paths = vec![s(&a), s(&b)];
        let r = copy_files_impl(&ops, &paths, &s(dest.path()), ConflictPolicy::Ask).unwrap().results;
        assert!(r.iter().all(|r| matches!(r, FileResult::Done { .. })));
        assert!(a.exists() && dest.path().join("a.jpg").exists());

        let r = apply_rename_impl(&ops, &paths, "x{nr}", 1).unwrap();
        assert_eq!(r.len(), 2);
        assert!(src.path().join("x1.jpg").exists() && src.path().join("x2.jpg").exists());
        let report = undo_file_batch_impl(&ops).unwrap().unwrap();
        assert_eq!(report.label, "Renamed 2 files");
        assert!(a.exists() && b.exists());

        let one = rename_file_impl(&ops, &s(&a), "c.jpg").unwrap();
        assert!(matches!(one, FileResult::Done { .. }));
        assert_eq!(undo_file_batch_impl(&ops).unwrap().unwrap().label, "Renamed 1 file");
        // The copy batch is still there (undoing it would send the copies to the real Recycle Bin).
        assert!(lock(&journal).can_undo());
    }

    #[test]
    fn batch_labels() {
        assert_eq!(batch_label("Copied", 3, 0, Some(Path::new("D:\\Ferie"))), "Copied 3 files to Ferie");
        assert_eq!(batch_label("Moved", 1, 0, Some(Path::new("D:\\"))), "Moved 1 file to D:\\");
        assert_eq!(batch_label("Renamed", 50, 0, None), "Renamed 50 files");
    }

    #[test]
    fn shift_delete_deletes_permanently_and_blocks_undo() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        let folder = dir.path().join("Old");
        fs::write(&file, b"x").unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("b.jpg"), b"y").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(dir.path().to_path_buf());
        assert!(drive_has_recycle_bin_impl(&allow, &s(&file)).unwrap(), "temp dir is on a fixed drive");
        let r = recycle_files_impl(&ops, &[s(&file), s(&folder)], true).unwrap();
        assert!(matches!(&r[..], [FileResult::Recycled { .. }, FileResult::Recycled { .. }]), "{r:?}");
        assert!(!file.exists() && !folder.exists());
        assert_eq!(next_undo_impl(&journal).as_deref(), Some("Deleted 2 items permanently"));
    }

    #[test]
    fn recent_targets_front_dedup_max8() {
        let db = db();
        assert!(get_recent_targets_impl(&db).unwrap().is_empty());
        for i in 0..10 {
            record_recent_target(&db, &format!("C:\\t{i}")).unwrap();
        }
        let r = get_recent_targets_impl(&db).unwrap();
        assert_eq!(r.len(), 8);
        assert_eq!(r[0], "C:\\t9");
        assert_eq!(r[7], "C:\\t2");
        // An existing target in another case moves to the front instead of repeating.
        record_recent_target(&db, "c:\\T5").unwrap();
        let r = get_recent_targets_impl(&db).unwrap();
        assert_eq!(r.len(), 8);
        assert_eq!(r[0], "c:\\T5");
        assert_eq!(r.iter().filter(|t| t.eq_ignore_ascii_case("c:\\t5")).count(), 1);
        assert_eq!(r[1], "C:\\t9");
        // Stored as a JSON array.
        let raw = lock(&db).get_setting("files.recent_targets").unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Vec<String>>(&raw).unwrap(), r);
    }

    #[test]
    fn quick_folders_validate_9_slots() {
        let db = db();
        assert_eq!(get_quick_folders_impl(&db).unwrap(), vec![None; 9]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.txt");
        fs::write(&file, b"x").unwrap();
        assert!(set_quick_folders_impl(&db, &vec![None; 8]).is_err());
        assert!(set_quick_folders_impl(&db, &vec![None; 10]).is_err());
        let mut slots = vec![None; 9];
        slots[0] = Some(s(&file));
        assert!(set_quick_folders_impl(&db, &slots).is_err());
        slots[0] = Some(s(&dir.path().join("missing")));
        assert!(set_quick_folders_impl(&db, &slots).is_err());
        assert_eq!(get_quick_folders_impl(&db).unwrap(), vec![None; 9]);
        slots[0] = None;
        slots[4] = Some(s(dir.path()));
        set_quick_folders_impl(&db, &slots).unwrap();
        assert_eq!(get_quick_folders_impl(&db).unwrap(), slots);
        // A slot kept unchanged is not re-validated (its drive may be unplugged right now).
        lock(&db)
            .set_setting("files.quick_folders", &serde_json::to_string(&{
                let mut v = vec![None::<String>; 9];
                v[1] = Some("Q:\\unplugged".into());
                v
            }).unwrap())
            .unwrap();
        let mut keep = vec![None; 9];
        keep[1] = Some("q:\\UNPLUGGED".to_string());
        keep[2] = Some(s(dir.path()));
        set_quick_folders_impl(&db, &keep).unwrap();
        assert_eq!(get_quick_folders_impl(&db).unwrap()[2], Some(s(dir.path())));
    }

    #[test]
    fn viewer_prefs_roundtrip() {
        let db = db();
        assert!(!get_viewer_prefs_impl(&db).unwrap().next_after_rating);
        set_viewer_prefs_impl(&db, &ViewerPrefs { next_after_rating: true }).unwrap();
        assert!(get_viewer_prefs_impl(&db).unwrap().next_after_rating);
        assert_eq!(lock(&db).get_setting("viewer.next_after_rating").unwrap().as_deref(), Some("true"));
        let v = serde_json::to_value(ViewerPrefs { next_after_rating: true }).unwrap();
        assert_eq!(v, serde_json::json!({ "nextAfterRating": true }));
    }

    #[test]
    fn paste_cut_from_lumen_moves_and_clears() {
        let src = tempfile::tempdir().unwrap();
        let open = tempfile::tempdir().unwrap();
        let file = src.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(src.path().to_path_buf());
        set_rating_impl(&allow, &db, &[s(&file)], 2).unwrap();
        let clip = FakeClipboard::default();
        clipboard_set_impl(&allow, &clip, &[s(&file)], true).unwrap();
        assert_eq!(clip.get().unwrap(), Some((vec![file.clone()], true)));

        // The user opens another folder and pastes there.
        allow.set_folder(open.path().to_path_buf());
        let r = clipboard_paste_impl(&ops, &clip, &s(open.path()), ConflictPolicy::Ask, None).unwrap().results;
        let new = s(&open.path().join("a.jpg"));
        assert_eq!(r, vec![FileResult::Done { from: s(&file), to: new.clone() }]);
        assert!(!file.exists());
        assert_eq!(clip.get().unwrap(), None);
        assert_eq!(get_meta_impl(&allow, &db, std::slice::from_ref(&new)).unwrap()[&new].stars, 2);
        assert!(lock(&journal).can_undo());

        // A copy (from Explorer) keeps the source and the clipboard.
        let other = src.path().join("b.jpg");
        fs::write(&other, b"y").unwrap();
        clip.set(std::slice::from_ref(&other), false).unwrap();
        let r = clipboard_paste_impl(&ops, &clip, &s(open.path()), ConflictPolicy::Ask, None).unwrap().results;
        assert!(matches!(&r[..], [FileResult::Done { .. }]));
        assert!(other.exists() && open.path().join("b.jpg").exists());
        assert!(clip.get().unwrap().is_some());

        // A cut that conflicts leaves the clipboard alone so the user can retry.
        fs::write(&other, b"z").unwrap();
        clip.set(std::slice::from_ref(&other), true).unwrap();
        let r = clipboard_paste_impl(&ops, &clip, &s(open.path()), ConflictPolicy::Ask, None).unwrap().results;
        assert!(matches!(&r[..], [FileResult::Conflict { .. }]));
        assert!(clip.get().unwrap().is_some());

        // Nothing on the clipboard: nothing happens.
        clip.clear().unwrap();
        assert!(clipboard_paste_impl(&ops, &clip, &s(open.path()), ConflictPolicy::Ask, None)
            .unwrap().results
            .is_empty());
    }

    #[test]
    fn paste_only_reruns_the_given_clipboard_files() {
        let src = tempfile::tempdir().unwrap();
        let open = tempfile::tempdir().unwrap();
        let (a, b) = (src.path().join("a.jpg"), src.path().join("b.jpg"));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        fs::write(open.path().join("b.jpg"), b"old").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(open.path().to_path_buf());
        let clip = FakeClipboard::default();
        clip.set(&[a.clone(), b.clone()], false).unwrap();
        let open_s = s(open.path());

        let r = clipboard_paste_impl(&ops, &clip, &open_s, ConflictPolicy::Ask, None).unwrap().results;
        assert!(matches!(&r[..], [FileResult::Done { .. }, FileResult::Conflict { .. }]));

        // Only the conflicting file is pasted again; a.jpg is not copied a second time.
        let only = [s(&b).to_uppercase()];
        let r = clipboard_paste_impl(&ops, &clip, &open_s, ConflictPolicy::KeepBoth, Some(&only)).unwrap().results;
        assert!(matches!(&r[..], [FileResult::Done { from, .. }] if *from == s(&b)));
        let mut names: Vec<String> =
            fs::read_dir(open.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["a.jpg", "b (2).jpg", "b.jpg"]);
    }

    #[test]
    fn search_allows_hits_and_returns_entries() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let file = elsewhere.path().join("beach.jpg");
        fs::write(&file, b"x").unwrap();
        let (allow, db) = (AllowList::new(), db());
        allow.set_folder(elsewhere.path().to_path_buf());
        add_tag_impl(&allow, &db, &[s(&file)], "Ferie").unwrap();
        lock(&db)
            .set_rating(&[(s(&dir.path().join("gone.jpg")), FileStat { size: 1, modified_ms: 1, id: None })], 3)
            .unwrap();
        allow.set_folder(dir.path().to_path_buf());
        assert!(!allow.is_allowed(&file));
        let q = SearchQuery { text: "fer".into(), ..Default::default() };
        let r = search_library_impl(&allow, &db, &q).unwrap();
        assert_eq!(r.files.len(), 1);
        assert_eq!(r.files[0].path, s(&file));
        assert!(!r.capped);
        assert!(allow.is_allowed(&file));
        let all = search_library_impl(&allow, &db, &SearchQuery::default()).unwrap();
        assert_eq!(all.files.len(), 1, "missing files are left out");
        let checked = std::cell::Cell::new(0);
        let unlocked = |p: &str| {
            assert!(db.try_lock().is_ok(), "the database is free while the disk is checked");
            checked.set(checked.get() + 1);
            Path::new(p).exists()
        };
        assert_eq!(search_with(&allow, &db, &SearchQuery::default(), &unlocked).unwrap().files.len(), 1);
        assert_eq!(checked.get(), 2);
        assert_eq!(all_tags_impl(&db).unwrap(), vec![TagCount { name: "Ferie".into(), count: 1 }]);
    }

    #[test]
    fn search_finds_folders_by_name_unless_it_asks_for_stars() {
        let dir = tempfile::tempdir().unwrap();
        // A name no real folder on the computer has: the user's own are looked through too.
        let folder = dir.path().join("in").join("lumen-test-q7x");
        fs::create_dir_all(&folder).unwrap();
        let (allow, db) = (AllowList::new(), db());
        let find = |q: SearchQuery| search_folders_impl(&allow, &db, &q, Some(s(dir.path()))).unwrap().folders;
        let text = || SearchQuery { text: "Q7X lumen".into(), ..Default::default() };
        let hits = find(text());
        assert_eq!(hits.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), [s(&folder)]);
        assert!(allow.is_allowed(&folder), "it can be renamed and gets its preview");
        assert!(find(SearchQuery { min_stars: Some(3), ..text() }).is_empty());
        assert!(find(SearchQuery { rejected: true, ..text() }).is_empty());
        assert!(find(SearchQuery::default()).is_empty());
    }

    #[test]
    fn new_folders_get_free_names_and_undo_removes_them() {
        let dir = tempfile::tempdir().unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(denied(create_folder_impl(&ops, &s(elsewhere.path()), None)));
        allow.set_folder(dir.path().to_path_buf());
        let open = s(dir.path());
        let first = create_folder_impl(&ops, &open, None).unwrap();
        let second = create_folder_impl(&ops, &open, None).unwrap();
        assert_eq!(Path::new(&first), dir.path().join("New folder"));
        assert_eq!(Path::new(&second), dir.path().join("New folder (2)"));
        let named = create_folder_impl(&ops, &open, Some("  Ferie 2024.06 ")).unwrap();
        assert_eq!(Path::new(&named), dir.path().join("Ferie 2024.06"));
        assert!(create_folder_impl(&ops, &open, Some("a:b")).is_err());
        // Inside a folder tile of the open folder too.
        let inner = create_folder_impl(&ops, &named, None).unwrap();
        assert!(Path::new(&inner).is_dir());
        assert_eq!(next_undo_impl(&journal).as_deref(), Some("Created New folder"));
        assert_eq!(undo_file_batch_impl(&ops).unwrap().unwrap().done, 1);
        assert!(!Path::new(&inner).exists());
        // Not while something is in it.
        fs::write(Path::new(&named).join("a.jpg"), b"x").unwrap();
        assert_eq!(undo_file_batch_impl(&ops).unwrap().unwrap().done, 0);
        assert!(Path::new(&named).is_dir());
    }

    #[test]
    fn a_moved_folder_takes_the_ratings_of_its_files_along() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let album = src.path().join("Album");
        fs::create_dir_all(album.join("inner")).unwrap();
        let (a, b) = (album.join("a.jpg"), album.join("inner").join("b.jpg"));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(src.path().to_path_buf());
        lock(&db).set_rating(&[(s(&a), file_stat(&a).unwrap()), (s(&b), file_stat(&b).unwrap())], 5).unwrap();
        let r = move_files_impl(&ops, &[s(&album)], &s(dest.path()), ConflictPolicy::Ask).unwrap().results;
        let moved = dest.path().join("Album");
        assert_eq!(r, vec![FileResult::Done { from: s(&album), to: s(&moved) }]);
        let new_b = s(&moved.join("inner").join("b.jpg"));
        let meta = lock(&db).get_meta(&[new_b.clone(), s(&b)]).unwrap();
        assert_eq!(meta.get(&new_b).map(|m| m.stars), Some(5));
        assert!(!meta.contains_key(&s(&b)));
        // Undo brings the folder and its ratings back.
        assert_eq!(undo_file_batch_impl(&ops).unwrap().unwrap().done, 1);
        assert!(b.exists());
        assert_eq!(lock(&db).get_meta(&[s(&b)]).unwrap()[&s(&b)].stars, 5);
    }

    #[test]
    fn properties_take_the_open_folder_itself() {
        let open = tempfile::tempdir().unwrap();
        let file = open.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        let allow = AllowList::new();
        allow.set_folder(open.path().to_path_buf());
        let paths = properties_paths_impl(&allow, &[s(open.path())]).unwrap();
        assert_eq!(paths, vec![open.path().to_path_buf()]);
        assert_eq!(properties_paths_impl(&allow, &[s(&file)]).unwrap().len(), 1);
        // Its parent, or anything else outside it, is still refused.
        assert!(denied(properties_paths_impl(&allow, &[s(open.path().parent().unwrap())])));
    }

    #[test]
    fn labels_count_folders_and_parts() {
        let done = |from: &str, folder: bool| Item {
            result: FileResult::Done { from: from.into(), to: format!("D:\\Backup\\{from}") },
            folder,
            partial: false,
        };
        let part = |from: &str| Item {
            result: FileResult::Failed { from: from.into(), error: MediaError::Io("x".into()) },
            folder: true,
            partial: true,
        };
        let to = Path::new("D:\\Backup");
        assert_eq!(transfer_batch_label("Moved", &[done("a.jpg", false), done("b.jpg", false)], 0, to), "Moved 2 files to Backup");
        assert_eq!(transfer_batch_label("Moved", &[done("C:\\Trip", true)], 0, to), "Moved 1 folder to Backup");
        assert_eq!(transfer_batch_label("Copied", &[done("a.jpg", false), done("C:\\Trip", true)], 0, to), "Copied 2 items to Backup");
        assert_eq!(transfer_batch_label("Moved", &[part("C:\\Trip")], 0, to), "Moved part of Trip to Backup");
        assert_eq!(
            transfer_batch_label("Moved", &[done("a.jpg", false), part("C:\\Trip"), part("C:\\Ferie")], 0, to),
            "Moved 1 file and parts of 2 items to Backup"
        );
        // Only the replaced file went to the bin (the new one then failed).
        let failed = Item { result: FileResult::Failed { from: "a.jpg".into(), error: MediaError::Io("x".into()) }, folder: false, partial: false };
        assert_eq!(transfer_batch_label("Copied", &[failed], 1, to), "Moved 1 replaced file to the Recycle Bin");
        assert_eq!(batch_label("Renamed", 1, 1, None), "Renamed 1 folder");
    }

    #[test]
    fn a_merge_that_fails_half_way_is_journaled_and_reported_as_partial() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let trip = src.path().join("Trip");
        fs::create_dir(&trip).unwrap();
        let (a, locked) = (trip.join("a.jpg"), trip.join("b.jpg"));
        fs::write(&a, b"a").unwrap();
        fs::write(&locked, b"b").unwrap();
        let existing = dest.path().join("Trip");
        fs::create_dir(&existing).unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(src.path().to_path_buf());
        let lock_b = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new().read(true).share_mode(0).open(&locked).unwrap()
        };
        let out = move_files_impl(&ops, &[s(&trip)], &s(dest.path()), ConflictPolicy::Replace).unwrap();
        drop(lock_b);
        assert!(matches!(&out.results[..], [FileResult::Failed { .. }]), "{:?}", out.results);
        assert_eq!((out.partial.clone(), out.folders.clone(), out.journaled), (vec![s(&trip)], vec![s(&trip)], true));
        let label = format!("Moved part of Trip to {}", dest.path().file_name().unwrap().to_string_lossy());
        assert_eq!(next_undo_impl(&journal), Some(label));
        // Undo takes back exactly what moved.
        let r = undo_file_batch_impl(&ops).unwrap().unwrap();
        assert_eq!((r.done, r.skipped.len()), (1, 0));
        assert!(a.exists() && locked.exists() && !existing.join("a.jpg").exists());
        // A batch that did nothing is not journaled, and says so.
        let out = move_files_impl(&ops, &[s(&trip)], &s(dest.path()), ConflictPolicy::Ask).unwrap();
        assert!(matches!(&out.results[..], [FileResult::Conflict { .. }]));
        assert!(!out.journaled && !lock(&journal).can_undo());
    }

    #[test]
    fn deletes_report_their_totals() {
        #[derive(Default)]
        struct Totals(std::cell::Cell<u64>, std::cell::Cell<u64>);
        impl JobSink for Totals {
            fn total(&self, items: u64, _: u64) {
                self.0.set(items);
            }
            fn current(&self, _: &Path) {}
            fn file_bytes(&self, _: u64) {}
            fn add_bytes(&self, _: u64) {}
            fn item_done(&self) {
                self.1.set(self.1.get() + 1);
            }
            fn cancelled(&self) -> bool {
                false
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (0..3).map(|i| dir.path().join(format!("{i}.jpg"))).collect();
        for f in &files {
            fs::write(f, b"x").unwrap();
        }
        let job = Totals::default();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &job };
        allow.set_folder(dir.path().to_path_buf());
        let paths: Vec<String> = files.iter().map(|f| s(f)).collect();
        recycle_files_impl(&ops, &paths, true).unwrap();
        assert_eq!((job.0.get(), job.1.get()), (3, 3));
    }

    #[test]
    fn thumbnails_follow_a_renamed_folder() {
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(cache_dir.path().to_path_buf());
        let open = tempfile::tempdir().unwrap();
        let album = open.path().join("Album");
        fs::create_dir_all(album.join("inner")).unwrap();
        let photo = album.join("inner").join("a.jpg");
        fs::write(&photo, b"photo").unwrap();
        cache.insert_for_test(&photo, b"thumb".to_vec());
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: Some(&cache), job: &crate::fileops::jobs::NoJob };
        allow.set_folder(open.path().to_path_buf());
        let r = rename_file_impl(&ops, &s(&album), "Trip").unwrap();
        assert!(matches!(r, FileResult::Done { .. }));
        assert_eq!(next_undo_impl(&journal).as_deref(), Some("Renamed 1 folder"));
        let moved = open.path().join("Trip").join("inner").join("a.jpg");
        assert_eq!(cache.get(&moved).as_deref(), Some(&b"thumb"[..]));
    }

    #[test]
    fn paste_into_a_folder_tile_and_folders_from_the_clipboard() {
        let src = tempfile::tempdir().unwrap();
        let open = tempfile::tempdir().unwrap();
        let tile = open.path().join("Ferie");
        fs::create_dir(&tile).unwrap();
        let album = src.path().join("Album");
        fs::create_dir(&album).unwrap();
        fs::write(album.join("x.jpg"), b"x").unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(open.path().to_path_buf());
        let clip = FakeClipboard::default();
        clip.set(std::slice::from_ref(&album), false).unwrap();
        let r = clipboard_paste_impl(&ops, &clip, &s(&tile), ConflictPolicy::Ask, None).unwrap().results;
        assert_eq!(r, vec![FileResult::Done { from: s(&album), to: s(&tile.join("Album")) }]);
        assert!(tile.join("Album").join("x.jpg").exists() && album.join("x.jpg").exists());
        // A folder deeper down is not a paste target.
        assert!(denied(clipboard_paste_impl(&ops, &clip, &s(&tile.join("Album")), ConflictPolicy::Ask, None)));
    }

    #[test]
    fn a_pasted_picture_is_saved_as_png_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let (allow, db, journal) = (AllowList::new(), db(), Mutex::new(Journal::new()));
        let ops = FileOps { allow: &allow, db: &db, journal: &journal, thumbs: None, job: &crate::fileops::jobs::NoJob };
        allow.set_folder(dir.path().to_path_buf());
        let img = image::RgbaImage::from_pixel(5, 4, image::Rgba([10, 20, 30, 200]));
        let a = save_pasted_image(&ops, dir.path(), &img).unwrap();
        let b = save_pasted_image(&ops, dir.path(), &img).unwrap();
        assert_ne!(a, b, "a second paste in the same second gets its own name");
        assert!(a.ends_with(".png") && Path::new(&a).file_name().unwrap().to_string_lossy().starts_with("Pasted image "));
        assert_eq!(image::open(&a).unwrap().to_rgba8(), img);
        assert!(next_undo_impl(&journal).unwrap().starts_with("Pasted Pasted image "));
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(denied(clipboard_paste_image_impl(&ops, &s(elsewhere.path()))));
    }

    #[test]
    fn confirm_recycle_setting_defaults_to_on() {
        let db = db();
        assert!(get_confirm_recycle_impl(&db).unwrap());
        set_confirm_recycle_impl(&db, false).unwrap();
        assert!(!get_confirm_recycle_impl(&db).unwrap());
    }
}
