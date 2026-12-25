//! The undo journal: one entry per file batch (move, copy, rename, delete, new folder), so Ctrl+Z
//! and Ctrl+Y can reverse and repeat it. Up to [`CAP`] batches are kept per session.
//!
//! The journal never touches the user's files itself; every effect goes through an [`Executor`],
//! so tests use a fake one and the app uses [`RealExecutor`].
//!
//! Rules:
//! - Undo checks each file is still where Lumen put it (and the original slot is free); files that
//!   changed are skipped and reported. Ops are undone in reverse order.
//! - Undoing a copy sends the copy to the Recycle Bin; redoing it takes it back out.
//! - Undoing a delete takes the file back out of the Recycle Bin (to its old name, never over
//!   another file); redoing it recycles it again. A file deleted permanently cannot come back:
//!   its batch stays in the journal so Ctrl+Z says so instead of undoing an older batch.
//! - Files that go to the Recycle Bin together (the copies an undo removes, the files a redo
//!   deletes again) go in as few shell operations as possible, as a Delete does.
//! - A partly undone batch goes to the redo stack with only the ops that were undone.
//! - A batch with no ops is never pushed.
//! - The journal is kept across restarts in a folder (`file-journal` in Lumen's data folder): a
//!   small `index.json` (labels, times, counts) and one `<id>.json` per batch with its ops, written
//!   once when the batch is pushed and read only when it is undone or redone. So a big import does
//!   not make every later rename rewrite megabytes, and a start reads only the index. Batches older
//!   than [`KEEP_DAYS`] days are dropped when it is opened.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::jobs::{JobSink, NoJob};
use super::recycle::{recycle_many, restore_from_bin, Recycled};
use super::transfer::{move_exact, Transfer};
use crate::error::MediaError;

/// Batches kept (undo and redo each).
pub const CAP: usize = 50;
/// Batches older than this are forgotten when the journal is read at start.
pub const KEEP_DAYS: u64 = 30;
const INDEX: &str = "index.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    /// A file or folder moved (or renamed by a move).
    Moved { from: PathBuf, to: PathBuf },
    /// A copy made at `created`; `bin` is where it is in the Recycle Bin after an undo.
    Copied { created: PathBuf, bin: Option<PathBuf> },
    Renamed { from: PathBuf, to: PathBuf },
    /// Sent to the Recycle Bin, where it is now `bin` (unknown: it can only be restored in Windows).
    Recycled { from: PathBuf, bin: Option<PathBuf> },
    /// Deleted for good (a drive without a Recycle Bin): never undone.
    Deleted { path: PathBuf },
    /// A new, empty folder.
    CreatedFolder { path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Batch {
    /// For the toast, e.g. "Moved 12 files to Ferie".
    pub label: String,
    pub ops: Vec<Op>,
    /// When it was done (ms since 1970); set by [`Journal::push`].
    #[serde(default)]
    pub at_ms: u64,
}

impl Batch {
    pub fn new(label: impl Into<String>, ops: Vec<Op>) -> Batch {
        Batch { label: label.into(), ops, at_ms: 0 }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// One row of the file history (newest first).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub label: String,
    pub at_ms: u64,
    pub items: usize,
    /// Undone (on the redo stack): Ctrl+Y repeats it.
    pub undone: bool,
}

/// What the index keeps of a batch; its ops are in `<id>.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    id: u64,
    label: String,
    at_ms: u64,
    items: usize,
}

/// `index.json`: both stacks, oldest first.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    undo: Vec<Meta>,
    redo: Vec<Meta>,
}

/// A batch in memory. Its ops are read from disk only when it is undone or redone.
#[derive(Debug)]
struct Entry {
    meta: Meta,
    /// None while they are only on disk.
    ops: Option<Vec<Op>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UndoReport {
    pub label: String,
    pub done: usize,
    /// (file, reason) for each file left alone.
    pub skipped: Vec<(String, String)>,
}

/// The effects the journal needs.
pub trait Executor {
    /// Moves the file or folder at `from` to `to`, replacing nothing.
    fn move_back(&self, from: &Path, to: &Path) -> Result<(), MediaError>;
    /// Sends files and folders to the Recycle Bin together; one result per path, in order: where
    /// it is in there, when known.
    fn recycle(&self, paths: &[PathBuf]) -> Vec<Result<Option<PathBuf>, MediaError>>;
    /// Takes `bin` (an item in the Recycle Bin) back out to `to`, replacing nothing.
    fn restore(&self, bin: &Path, to: &Path) -> Result<(), MediaError>;
    /// Removes an empty folder (an error when it is not empty).
    fn remove_empty_folder(&self, p: &Path) -> Result<(), MediaError>;
    /// Creates a folder.
    fn create_folder(&self, p: &Path) -> Result<(), MediaError>;
    /// Whether anything (file, folder, link) is at `p`.
    fn exists(&self, p: &Path) -> bool;
    /// Whether two paths name the same place, differing at most in case (Windows names are
    /// case-insensitive).
    fn same_place(&self, a: &Path, b: &Path) -> bool {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
    /// Progress of the undo or redo: one item per op. [`Executor::recycle`] counts the items it
    /// sends to the bin itself.
    fn job(&self) -> &dyn JobSink {
        &NoJob
    }
}

#[derive(Debug, Default)]
pub struct Journal {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    /// Where the journal is kept across restarts (none in tests).
    dir: Option<PathBuf>,
    next_id: u64,
}

impl Journal {
    pub fn new() -> Self {
        Self::default()
    }

    /// The journal kept in the folder `dir`: what an earlier run left (batches of the last
    /// [`KEEP_DAYS`] days). Only the small index is read now. An unreadable index is set aside and
    /// logged; batch files nothing refers to any more (a crash between two writes) are removed.
    pub fn open(dir: PathBuf) -> Self {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("lumen: could not create the file history folder {}: {e}", dir.display());
        }
        let index_file = dir.join(INDEX);
        let index = match std::fs::read(&index_file) {
            Ok(bytes) => serde_json::from_slice::<Index>(&bytes).unwrap_or_else(|e| {
                eprintln!("lumen: the file history {} could not be read, starting a new one: {e}", index_file.display());
                let aside = index_file.with_extension("json.bad");
                if let Err(e) = std::fs::rename(&index_file, &aside) {
                    eprintln!("lumen: could not set {} aside: {e}", index_file.display());
                }
                Index::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Index::default(),
            Err(e) => {
                eprintln!("lumen: could not read the file history {}: {e}", index_file.display());
                Index::default()
            }
        };
        let oldest = now_ms().saturating_sub(KEEP_DAYS * 24 * 3600 * 1000);
        let fresh = |v: Vec<Meta>| -> Vec<Entry> {
            v.into_iter().filter(|m| m.at_ms >= oldest).map(|meta| Entry { meta, ops: None }).collect()
        };
        let (undo, redo) = (fresh(index.undo), fresh(index.redo));
        let next_id = undo.iter().chain(&redo).map(|e| e.meta.id + 1).max().unwrap_or(1);
        let j = Journal { undo, redo, dir: Some(dir), next_id };
        j.remove_unreferenced();
        j.save_index();
        j
    }

    fn batch_file(dir: &Path, id: u64) -> PathBuf {
        dir.join(format!("{id}.json"))
    }

    /// Writes `bytes` to `file` through a temp file, so a crash never leaves half of it.
    fn write_file(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, file))
    }

    /// Writes the index (labels, times, counts of both stacks).
    fn save_index(&self) {
        let Some(dir) = &self.dir else { return };
        let metas = |v: &[Entry]| v.iter().map(|e| e.meta.clone()).collect::<Vec<_>>();
        let index = Index { undo: metas(&self.undo), redo: metas(&self.redo) };
        let file = dir.join(INDEX);
        match serde_json::to_vec(&index) {
            Ok(json) => {
                if let Err(e) = Self::write_file(&file, &json) {
                    eprintln!("lumen: could not save the file history to {}: {e}", file.display());
                }
            }
            Err(e) => eprintln!("lumen: could not store the file history: {e}"),
        }
    }

    /// Writes the ops of a new or changed batch to its own file.
    fn save_ops(&self, id: u64, ops: &[Op]) {
        let Some(dir) = &self.dir else { return };
        let file = Self::batch_file(dir, id);
        match serde_json::to_vec(ops) {
            Ok(json) => {
                if let Err(e) = Self::write_file(&file, &json) {
                    eprintln!("lumen: could not save a file history batch to {}: {e}", file.display());
                }
            }
            Err(e) => eprintln!("lumen: could not store a file history batch: {e}"),
        }
    }

    /// Removes the ops file of a batch that left the journal.
    fn forget(&self, id: u64) {
        let Some(dir) = &self.dir else { return };
        let file = Self::batch_file(dir, id);
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("lumen: could not remove {}: {e}", file.display()),
        }
    }

    /// Removes the batch files (and temp files) the index does not refer to.
    fn remove_unreferenced(&self) {
        let Some(dir) = &self.dir else { return };
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("lumen: could not list the file history folder {}: {e}", dir.display());
                return;
            }
        };
        let live: std::collections::HashSet<String> =
            self.undo.iter().chain(&self.redo).map(|e| format!("{}.json", e.meta.id)).collect();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_batch = name.strip_suffix(".json").is_some_and(|n| n.parse::<u64>().is_ok());
            if (is_batch && !live.contains(&name)) || name.ends_with(".tmp") {
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    eprintln!("lumen: could not remove {}: {e}", entry.path().display());
                }
            }
        }
    }

    /// The ops of `entry`, read from its file when they are not in memory.
    fn load(&self, entry: &mut Entry) -> Result<Vec<Op>, String> {
        if let Some(ops) = entry.ops.take() {
            return Ok(ops);
        }
        let Some(dir) = &self.dir else { return Ok(Vec::new()) };
        let file = Self::batch_file(dir, entry.meta.id);
        let bytes = std::fs::read(&file).map_err(|e| format!("its record {} could not be read ({e})", file.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its record {} is damaged ({e})", file.display()))
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    /// Puts `entry` on top of a stack; the oldest batch beyond [`CAP`] is forgotten.
    fn keep(&mut self, redo: bool, entry: Entry) {
        let stack = if redo { &mut self.redo } else { &mut self.undo };
        stack.push(entry);
        if stack.len() > CAP {
            let dropped = stack.remove(0);
            self.forget(dropped.meta.id);
        }
    }

    /// The batches, newest first: what Ctrl+Y would redo, then what Ctrl+Z would undo.
    pub fn history(&self) -> Vec<HistoryEntry> {
        let row = |e: &Entry, undone: bool| HistoryEntry {
            label: e.meta.label.clone(),
            at_ms: e.meta.at_ms,
            items: e.meta.items,
            undone,
        };
        let redo = self.redo.iter().map(|e| row(e, true));
        let undo = self.undo.iter().rev().map(|e| row(e, false));
        // Undo takes the newest batch first, so the redo stack runs from newest (bottom) to
        // oldest (top, what Ctrl+Y repeats next): in order, it is already newest first.
        redo.chain(undo).collect()
    }

    /// Records a new batch; anything that could be redone is forgotten.
    pub fn push(&mut self, batch: Batch) {
        if batch.ops.is_empty() {
            return;
        }
        let id = self.new_id();
        let meta = Meta { id, label: batch.label, at_ms: now_ms(), items: batch.ops.len() };
        // The batch's file first: the index never refers to a batch that is not on disk.
        self.save_ops(id, &batch.ops);
        for e in std::mem::take(&mut self.redo) {
            self.forget(e.meta.id);
        }
        self.keep(false, Entry { meta, ops: Some(batch.ops) });
        self.save_index();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The label of the batch Ctrl+Z would undo.
    pub fn next_undo(&self) -> Option<&str> {
        self.undo.last().map(|e| e.meta.label.as_str())
    }

    /// Undoes the last batch; None when there is nothing to undo.
    pub fn undo(&mut self, exec: &dyn Executor) -> Option<UndoReport> {
        let entry = self.undo.pop()?;
        Some(self.run(exec, entry, Direction::Undo))
    }

    /// Repeats the last undone batch; None when there is nothing to redo.
    pub fn redo(&mut self, exec: &dyn Executor) -> Option<UndoReport> {
        let entry = self.redo.pop()?;
        Some(self.run(exec, entry, Direction::Redo))
    }

    /// Undoes or redoes `entry` (already off its stack); what got done goes on the other stack.
    fn run(&mut self, exec: &dyn Executor, mut entry: Entry, dir: Direction) -> UndoReport {
        let label = entry.meta.label.clone();
        let ops = match self.load(&mut entry) {
            Ok(ops) => ops,
            Err(why) => {
                eprintln!("lumen: could not {dir:?} {label}: {why}");
                self.forget(entry.meta.id);
                self.save_index();
                return UndoReport { label: label.clone(), done: 0, skipped: vec![(label, why)] };
            }
        };
        let (done_ops, skipped) = apply(exec, &ops, dir);
        let done = done_ops.len();
        if done > 0 {
            let at_ms = if dir == Direction::Undo { entry.meta.at_ms } else { now_ms() };
            // Unchanged ops keep their file; changed ones (fewer, or with bin items) get a new one.
            let id = if done_ops == ops {
                entry.meta.id
            } else {
                let id = self.new_id();
                self.save_ops(id, &done_ops);
                self.forget(entry.meta.id);
                id
            };
            let meta = Meta { id, label: label.clone(), at_ms, items: done };
            self.keep(dir == Direction::Undo, Entry { meta, ops: Some(done_ops) });
        } else {
            self.forget(entry.meta.id);
        }
        self.save_index();
        UndoReport { label, done, skipped }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Undo,
    Redo,
}

type Skip = (PathBuf, String);

/// Undoes (in reverse order) or redoes `ops`. Returns the ops as they now stand, in their original
/// order (what the other direction repeats), and the files left alone in the order they came up.
/// A run of ops that each send one path to the Recycle Bin goes to the bin in one call.
fn apply(exec: &dyn Executor, ops: &[Op], dir: Direction) -> (Vec<Op>, Vec<(String, String)>) {
    let job = exec.job();
    job.total(ops.len() as u64, 0);
    let order: Vec<usize> = match dir {
        Direction::Undo => (0..ops.len()).rev().collect(),
        Direction::Redo => (0..ops.len()).collect(),
    };
    let mut out: Vec<Option<Result<Op, Skip>>> = vec![None; ops.len()];
    let mut run: Vec<usize> = Vec::new();
    for &i in &order {
        if to_bin(&ops[i], dir).is_some() {
            run.push(i);
            continue;
        }
        recycle_run(exec, ops, dir, &mut run, &mut out);
        job.current(op_path(&ops[i]));
        out[i] = Some(match dir {
            Direction::Undo => undo_op(exec, &ops[i]),
            Direction::Redo => redo_op(exec, &ops[i]),
        });
        job.item_done();
    }
    recycle_run(exec, ops, dir, &mut run, &mut out);
    let mut skipped = Vec::new();
    for &i in &order {
        if let Some(Err((file, why))) = &out[i] {
            skipped.push((file.to_string_lossy().into_owned(), why.clone()));
        }
    }
    let done = out.into_iter().flatten().filter_map(Result::ok).collect();
    (done, skipped)
}

/// The path an op sends to the Recycle Bin in this direction: the copy an undo removes, the file
/// a redo deletes again.
fn to_bin(op: &Op, dir: Direction) -> Option<&Path> {
    match (op, dir) {
        (Op::Copied { created, .. }, Direction::Undo) => Some(created),
        (Op::Recycled { from, .. }, Direction::Redo) => Some(from),
        _ => None,
    }
}

/// The file an op is about, for the progress line.
fn op_path(op: &Op) -> &Path {
    match op {
        Op::Moved { to, .. } | Op::Renamed { to, .. } => to,
        Op::Copied { created, .. } => created,
        Op::Recycled { from, .. } => from,
        Op::Deleted { path } | Op::CreatedFolder { path } => path,
    }
}

/// Sends the paths of the pending ops `run` to the Recycle Bin in one call and settles them.
fn recycle_run(exec: &dyn Executor, ops: &[Op], dir: Direction, run: &mut Vec<usize>, out: &mut [Option<Result<Op, Skip>>]) {
    if run.is_empty() {
        return;
    }
    let mut paths = Vec::with_capacity(run.len());
    let mut sent = Vec::with_capacity(run.len());
    for i in run.drain(..) {
        let Some(p) = to_bin(&ops[i], dir) else { continue };
        if exec.exists(p) {
            paths.push(p.to_path_buf());
            sent.push(i);
        } else {
            let why = match dir {
                Direction::Undo => "the copy is no longer where Lumen put it",
                Direction::Redo => "the file is no longer there",
            };
            out[i] = Some(Err((p.to_path_buf(), why.into())));
            exec.job().item_done();
        }
    }
    if paths.is_empty() {
        return;
    }
    let results = exec.recycle(&paths);
    for (k, i) in sent.into_iter().enumerate() {
        let p = &paths[k];
        out[i] = Some(match results.get(k) {
            Some(Ok(bin)) => Ok(match &ops[i] {
                Op::Copied { created, .. } => Op::Copied { created: created.clone(), bin: bin.clone() },
                _ => Op::Recycled { from: p.clone(), bin: bin.clone() },
            }),
            Some(Err(e)) => Err((p.clone(), e.to_string())),
            None => Err((p.clone(), "the Recycle Bin did not answer".into())),
        });
    }
}

/// Moves `at` to `slot` if `at` is still there and `slot` is free. A slot that differs from `at`
/// only in case is the same file (a case-only rename), not a clash. A skip names the path that is
/// missing or in the way.
fn relocate(exec: &dyn Executor, at: &Path, slot: &Path, gone: &str, taken: &str) -> Result<(), Skip> {
    if !exec.exists(at) {
        return Err((at.to_path_buf(), gone.to_string()));
    }
    if !exec.same_place(at, slot) && exec.exists(slot) {
        return Err((slot.to_path_buf(), taken.to_string()));
    }
    exec.move_back(at, slot).map_err(|e| (at.to_path_buf(), e.to_string()))
}

/// Takes `bin` out of the Recycle Bin to `to` if it is still in there and `to` is free.
fn restore(exec: &dyn Executor, bin: &Path, to: &Path) -> Result<(), Skip> {
    if !exec.exists(bin) {
        return Err((to.to_path_buf(), "it is no longer in the Recycle Bin".into()));
    }
    if exec.exists(to) {
        return Err((to.to_path_buf(), "another file has its name now".into()));
    }
    exec.restore(bin, to).map_err(|e| (to.to_path_buf(), e.to_string()))
}

/// Undoes one op that does not go to the Recycle Bin; the result is the op as it now stands
/// (what redo repeats).
fn undo_op(exec: &dyn Executor, op: &Op) -> Result<Op, Skip> {
    match op {
        Op::Moved { from, to } | Op::Renamed { from, to } => {
            relocate(exec, to, from, "the file is no longer where Lumen put it", "the original name is taken")
                .map(|()| op.clone())
        }
        Op::Copied { created, .. } => {
            // Copies go to the bin together (`recycle_run`); one on its own goes alone.
            if !exec.exists(created) {
                return Err((created.clone(), "the copy is no longer where Lumen put it".into()));
            }
            let bin = recycle_alone(exec, created)?;
            Ok(Op::Copied { created: created.clone(), bin })
        }
        Op::Recycled { from, bin: Some(bin) } => restore(exec, bin, from).map(|()| op.clone()),
        Op::Recycled { from, bin: None } => {
            Err((from.clone(), "restore it from the Recycle Bin in Windows".into()))
        }
        Op::Deleted { path } => Err((path.clone(), "it was deleted permanently and cannot be restored".into())),
        Op::CreatedFolder { path } => {
            if !exec.exists(path) {
                return Err((path.clone(), "the folder is no longer there".into()));
            }
            exec.remove_empty_folder(path).map(|()| op.clone()).map_err(|_| (path.clone(), "the folder is not empty".into()))
        }
    }
}

fn redo_op(exec: &dyn Executor, op: &Op) -> Result<Op, Skip> {
    match op {
        Op::Moved { from, to } | Op::Renamed { from, to } => {
            relocate(exec, from, to, "the file is no longer at its original place", "the target name is taken")
                .map(|()| op.clone())
        }
        Op::Copied { created, bin: Some(bin) } => {
            restore(exec, bin, created).map(|()| Op::Copied { created: created.clone(), bin: None })
        }
        Op::Copied { created, bin: None } => Err((created.clone(), "this copy cannot be made again".into())),
        Op::Recycled { from, .. } => {
            if !exec.exists(from) {
                return Err((from.clone(), "the file is no longer there".into()));
            }
            let bin = recycle_alone(exec, from)?;
            Ok(Op::Recycled { from: from.clone(), bin })
        }
        Op::Deleted { path } => Err((path.clone(), "it was deleted permanently".into())),
        Op::CreatedFolder { path } => {
            if exec.exists(path) {
                return Err((path.clone(), "the name is taken".into()));
            }
            exec.create_folder(path).map(|()| op.clone()).map_err(|e| (path.clone(), e.to_string()))
        }
    }
}

/// One path to the Recycle Bin.
fn recycle_alone(exec: &dyn Executor, p: &Path) -> Result<Option<PathBuf>, Skip> {
    match exec.recycle(std::slice::from_ref(&p.to_path_buf())).pop() {
        Some(r) => r.map_err(|e| (p.to_path_buf(), e.to_string())),
        None => Err((p.to_path_buf(), "the Recycle Bin did not answer".into())),
    }
}

/// The real disk. `on_moved(old, new)` runs for each file moved, so the library follows it.
pub struct RealExecutor<'a> {
    pub on_moved: &'a dyn Fn(&Path, &Path),
    /// Progress and Cancel of the undo or redo.
    pub job: &'a dyn JobSink,
}

impl<'a> RealExecutor<'a> {
    pub fn new(on_moved: &'a dyn Fn(&Path, &Path)) -> Self {
        RealExecutor { on_moved, job: &NoJob }
    }
}

/// The Recycle Bin for one path, as the Transfer seam wants it.
pub fn recycle_one(p: &Path) -> Result<Option<PathBuf>, MediaError> {
    match recycle_many(std::slice::from_ref(&p.to_path_buf()), &NoJob).pop() {
        Some(Recycled::Done(bin)) => Ok(bin),
        Some(Recycled::Failed(e)) => Err(e),
        Some(Recycled::Cancelled) | None => Err(MediaError::Io(format!("no Recycle Bin result for {}", p.display()))),
    }
}

impl Executor for RealExecutor<'_> {
    fn move_back(&self, from: &Path, to: &Path) -> Result<(), MediaError> {
        let t = Transfer::real(self.on_moved, &recycle_one, &|_| {}, self.job);
        move_exact(&t, from, to)
    }

    /// One shell operation per 200 paths (`recycle_many`), which also counts them as done.
    fn recycle(&self, paths: &[PathBuf]) -> Vec<Result<Option<PathBuf>, MediaError>> {
        recycle_many(paths, self.job)
            .into_iter()
            .map(|r| match r {
                Recycled::Done(bin) => Ok(bin),
                Recycled::Failed(e) => Err(e),
                Recycled::Cancelled => Err(MediaError::Io("cancelled".into())),
            })
            .collect()
    }

    fn restore(&self, bin: &Path, to: &Path) -> Result<(), MediaError> {
        let r = restore_from_bin(bin, to);
        if r.is_ok() {
            (self.on_moved)(to, to);
        }
        r
    }

    fn remove_empty_folder(&self, p: &Path) -> Result<(), MediaError> {
        let v = crate::edit::output::verbatim(p).map_err(|e| crate::edit::output::io_error(e, "remove", p))?;
        super::transfer::remove_folder(&v).map_err(|e| crate::edit::output::io_error(e, "remove", p))
    }

    fn create_folder(&self, p: &Path) -> Result<(), MediaError> {
        let v = crate::edit::output::verbatim(p).map_err(|e| crate::edit::output::io_error(e, "create", p))?;
        std::fs::create_dir(v).map_err(|e| crate::edit::output::io_error(e, "create", p))
    }

    fn exists(&self, p: &Path) -> bool {
        std::fs::symlink_metadata(p).is_ok()
    }

    fn job(&self) -> &dyn JobSink {
        self.job
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    /// A pretend disk: a set of existing paths, and a pretend Recycle Bin.
    struct Fake {
        files: RefCell<HashSet<PathBuf>>,
        recycled: RefCell<Vec<PathBuf>>,
        /// Recycle Bin calls (one shell operation each in the app).
        calls: std::cell::Cell<usize>,
    }

    impl Fake {
        fn with(paths: &[&str]) -> Self {
            Fake {
                files: RefCell::new(paths.iter().map(PathBuf::from).collect()),
                recycled: RefCell::new(Vec::new()),
                calls: std::cell::Cell::new(0),
            }
        }
        fn has(&self, p: &str) -> bool {
            self.files.borrow().contains(Path::new(p))
        }
    }

    impl Executor for Fake {
        fn move_back(&self, from: &Path, to: &Path) -> Result<(), MediaError> {
            let mut f = self.files.borrow_mut();
            f.remove(from);
            f.insert(to.to_path_buf());
            Ok(())
        }
        fn recycle(&self, paths: &[PathBuf]) -> Vec<Result<Option<PathBuf>, MediaError>> {
            self.calls.set(self.calls.get() + 1);
            paths
                .iter()
                .map(|p| {
                    self.files.borrow_mut().remove(p);
                    self.recycled.borrow_mut().push(p.to_path_buf());
                    let bin = PathBuf::from(format!("bin/{}", self.recycled.borrow().len()));
                    self.files.borrow_mut().insert(bin.clone());
                    Ok(Some(bin))
                })
                .collect()
        }
        fn restore(&self, bin: &Path, to: &Path) -> Result<(), MediaError> {
            self.move_back(bin, to)
        }
        fn remove_empty_folder(&self, p: &Path) -> Result<(), MediaError> {
            let mut f = self.files.borrow_mut();
            let prefix = format!("{}/", p.display());
            if f.iter().any(|x| x.to_string_lossy().starts_with(&prefix)) {
                return Err(MediaError::Io("not empty".into()));
            }
            f.remove(p);
            Ok(())
        }
        fn create_folder(&self, p: &Path) -> Result<(), MediaError> {
            self.files.borrow_mut().insert(p.to_path_buf());
            Ok(())
        }
        fn exists(&self, p: &Path) -> bool {
            self.files.borrow().contains(p)
        }
    }

    fn mv(from: &str, to: &str) -> Op {
        Op::Moved { from: from.into(), to: to.into() }
    }

    fn batch(label: &str, ops: Vec<Op>) -> Batch {
        Batch::new(label, ops)
    }

    #[test]
    fn kept_across_restarts_with_a_history() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("file-journal");
        let fake = Fake::with(&["d/a.jpg", "d/b.jpg"]);
        {
            let mut j = Journal::open(dir.clone());
            j.push(batch("Moved 1 file to E", vec![mv("d/a.jpg", "e/a.jpg")]));
            fake.move_back(Path::new("d/a.jpg"), Path::new("e/a.jpg")).unwrap();
            j.push(batch("Renamed 1 file", vec![Op::Renamed { from: "d/b.jpg".into(), to: "d/c.jpg".into() }]));
            fake.move_back(Path::new("d/b.jpg"), Path::new("d/c.jpg")).unwrap();
            assert_eq!(j.undo(&fake).unwrap().label, "Renamed 1 file");
        }
        let mut j = Journal::open(dir.clone());
        // Only the index is read at start; a batch's ops are read when it is undone.
        assert!(j.undo.iter().chain(&j.redo).all(|e| e.ops.is_none()));
        let h = j.history();
        assert_eq!(h.iter().map(|e| (e.label.as_str(), e.undone)).collect::<Vec<_>>(), [("Renamed 1 file", true), ("Moved 1 file to E", false)]);
        assert!(h.iter().all(|e| e.at_ms > 0 && e.items == 1));
        assert_eq!(j.undo(&fake).unwrap().done, 1);
        assert!(fake.exists(Path::new("d/a.jpg")));
        // One file per batch on disk, plus the index; nothing left of batches that are gone.
        let names: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(names.contains(&"index.json".to_string()));

        // Old batches are dropped when read; a damaged index is set aside; stray batch files go.
        let old = Index { undo: vec![Meta { id: 7, label: "old".into(), at_ms: 1, items: 1 }], redo: vec![] };
        std::fs::write(dir.join("index.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        std::fs::write(dir.join("7.json"), b"[]").unwrap();
        let j = Journal::open(dir.clone());
        assert!(!j.can_undo() && !j.can_redo());
        assert!(!dir.join("7.json").exists());
        std::fs::write(dir.join("index.json"), b"{nope").unwrap();
        assert!(!Journal::open(dir.clone()).can_undo());
        assert!(dir.join("index.json.bad").exists());
    }

    #[test]
    fn a_big_batch_is_written_once_not_with_every_later_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("file-journal");
        let mut j = Journal::open(dir.clone());
        let big: Vec<Op> = (0..5000).map(|i| mv(&format!("s/{i:05}.jpg"), &format!("d/{i:05}.jpg"))).collect();
        j.push(batch("Moved 5000 files to d", big));
        let big_file = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.file_name().unwrap() != "index.json")
            .unwrap();
        let written = std::fs::metadata(&big_file).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        j.push(batch("Renamed 1 file", vec![Op::Renamed { from: "d/a.jpg".into(), to: "d/b.jpg".into() }]));
        assert_eq!(std::fs::metadata(&big_file).unwrap().modified().unwrap(), written, "the big batch was not rewritten");
        assert!(std::fs::metadata(dir.join("index.json")).unwrap().len() < 1000);
        // The big batch still undoes after a restart.
        let mut j = Journal::open(dir.clone());
        let top = j.undo.pop().unwrap();
        assert_eq!(top.meta.label, "Renamed 1 file");
        let paths: Vec<String> = (0..5000).map(|i| format!("d/{i:05}.jpg")).collect();
        let fake = Fake::with(&paths.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(j.undo(&fake).unwrap().done, 5000);
        assert!(fake.has("s/00000.jpg"));
    }

    #[test]
    fn undo_of_many_copies_and_redo_of_a_delete_use_one_recycle_call() {
        let paths: Vec<String> = (0..2000).map(|i| format!("d/{i}.jpg")).collect();
        let fake = Fake::with(&paths.iter().map(String::as_str).collect::<Vec<_>>());
        let mut j = Journal::new();
        j.push(batch("Copied 2000 files", paths.iter().map(|p| Op::Copied { created: p.into(), bin: None }).collect()));
        let r = j.undo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len()), (2000, 0));
        assert_eq!(fake.calls.get(), 1, "one call for the whole batch");
        assert!(!fake.has("d/0.jpg"));

        // A delete undone and done again: one call for the files that go back to the bin.
        let fake = Fake::with(&["bin/a", "bin/b", "bin/c"]);
        let mut j = Journal::new();
        let rec = |f: &str, b: &str| Op::Recycled { from: f.into(), bin: Some(b.into()) };
        j.push(batch(
            "Moved 3 files to the Recycle Bin",
            vec![rec("d/a.jpg", "bin/a"), rec("d/b.jpg", "bin/b"), rec("d/c.jpg", "bin/c")],
        ));
        assert_eq!(j.undo(&fake).unwrap().done, 3);
        let r = j.redo(&fake).unwrap();
        assert_eq!((r.done, fake.calls.get()), (3, 1));
        assert!(!fake.has("d/a.jpg") && !fake.has("d/c.jpg"));

        // Order still holds in a mixed batch: a Replace's copy is removed before the replaced
        // file comes back out of the bin to its name.
        let fake = Fake::with(&["d/a.jpg", "bin/old"]);
        let mut j = Journal::new();
        j.push(batch("Copied 1 file", vec![rec("d/a.jpg", "bin/old"), Op::Copied { created: "d/a.jpg".into(), bin: None }]));
        let r = j.undo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len()), (2, 0), "{:?}", r.skipped);
        assert!(fake.has("d/a.jpg") && !fake.has("bin/old"));
    }

    #[derive(Default)]
    struct Count {
        total: std::cell::Cell<u64>,
        done: std::cell::Cell<u64>,
    }

    impl JobSink for Count {
        fn total(&self, items: u64, _: u64) {
            self.total.set(items);
        }
        fn current(&self, _: &Path) {}
        fn file_bytes(&self, _: u64) {}
        fn add_bytes(&self, _: u64) {}
        fn item_done(&self) {
            self.done.set(self.done.get() + 1);
        }
        fn cancelled(&self) -> bool {
            false
        }
    }

    /// The fake disk with a job that counts, as the app's executor has.
    struct Counted {
        fake: Fake,
        count: Count,
    }

    impl Executor for Counted {
        fn move_back(&self, from: &Path, to: &Path) -> Result<(), MediaError> {
            self.fake.move_back(from, to)
        }
        fn recycle(&self, paths: &[PathBuf]) -> Vec<Result<Option<PathBuf>, MediaError>> {
            // As recycle_many does: each path counts as done.
            for _ in paths {
                self.count.item_done();
            }
            self.fake.recycle(paths)
        }
        fn restore(&self, bin: &Path, to: &Path) -> Result<(), MediaError> {
            self.fake.restore(bin, to)
        }
        fn remove_empty_folder(&self, p: &Path) -> Result<(), MediaError> {
            self.fake.remove_empty_folder(p)
        }
        fn create_folder(&self, p: &Path) -> Result<(), MediaError> {
            self.fake.create_folder(p)
        }
        fn exists(&self, p: &Path) -> bool {
            self.fake.exists(p)
        }
        fn job(&self) -> &dyn JobSink {
            &self.count
        }
    }

    #[test]
    fn undo_reports_its_totals() {
        let exec = Counted { fake: Fake::with(&["d/a.jpg", "d/b.jpg", "d/c.jpg"]), count: Count::default() };
        let mut j = Journal::new();
        j.push(batch(
            "mixed",
            vec![
                mv("s/a.jpg", "d/a.jpg"),
                Op::Copied { created: "d/b.jpg".into(), bin: None },
                Op::Copied { created: "d/gone.jpg".into(), bin: None },
                mv("s/c.jpg", "d/c.jpg"),
            ],
        ));
        let r = j.undo(&exec).unwrap();
        assert_eq!((r.done, r.skipped.len()), (3, 1));
        assert_eq!((exec.count.total.get(), exec.count.done.get()), (4, 4));
    }

    #[test]
    fn undo_redo_move() {
        let fake = Fake::with(&["d/a.jpg", "d/b.jpg"]);
        let mut j = Journal::new();
        j.push(batch("Moved 2 files", vec![mv("s/a.jpg", "d/a.jpg"), mv("s/b.jpg", "d/b.jpg")]));
        assert_eq!(j.next_undo(), Some("Moved 2 files"));
        let r = j.undo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len(), r.label.as_str()), (2, 0, "Moved 2 files"));
        assert!(fake.has("s/a.jpg") && fake.has("s/b.jpg") && !fake.has("d/a.jpg"));
        assert!(j.undo(&fake).is_none());
        let r = j.redo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len()), (2, 0));
        assert!(fake.has("d/a.jpg") && fake.has("d/b.jpg") && !fake.has("s/a.jpg"));
        // and it can be undone again
        assert_eq!(j.undo(&fake).unwrap().done, 2);
    }

    #[test]
    fn undo_copy_recycles_copies_and_redo_takes_them_back() {
        let fake = Fake::with(&["s/a.jpg", "d/a.jpg", "d/b.jpg"]);
        let mut j = Journal::new();
        let copied = |p: &str| Op::Copied { created: p.into(), bin: None };
        j.push(batch("Copied", vec![copied("d/a.jpg"), copied("d/b.jpg")]));
        let r = j.undo(&fake).unwrap();
        assert_eq!(r.done, 2);
        // reverse order
        assert_eq!(*fake.recycled.borrow(), vec![PathBuf::from("d/b.jpg"), PathBuf::from("d/a.jpg")]);
        assert!(fake.has("s/a.jpg") && !fake.has("d/a.jpg"));
        // redo restores them from the bin
        let r = j.redo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len()), (2, 0));
        assert!(fake.has("d/a.jpg") && fake.has("d/b.jpg"));
        assert!(j.can_undo() && !j.can_redo());
        // A copy whose bin item is unknown cannot be redone.
        let mut j = Journal::new();
        j.push(batch("c", vec![copied("x")]));
        j.redo.push(j.undo.pop().unwrap());
        let r = j.redo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len()), (0, 1));
    }

    #[test]
    fn undo_of_a_delete_restores_from_the_bin() {
        let fake = Fake::with(&["bin/9"]);
        let mut j = Journal::new();
        j.push(batch(
            "Moved 2 files to the Recycle Bin",
            vec![
                Op::Recycled { from: "d/a.jpg".into(), bin: Some("bin/9".into()) },
                Op::Recycled { from: "d/b.jpg".into(), bin: None },
            ],
        ));
        let r = j.undo(&fake).unwrap();
        assert_eq!(r.done, 1);
        assert_eq!(r.skipped, vec![("d/b.jpg".to_string(), "restore it from the Recycle Bin in Windows".to_string())]);
        assert!(fake.has("d/a.jpg") && !fake.has("bin/9"));
        // Redo recycles it again; the next undo uses the new bin item.
        let r = j.redo(&fake).unwrap();
        assert_eq!(r.done, 1);
        assert!(!fake.has("d/a.jpg"));
        assert_eq!(j.undo(&fake).unwrap().done, 1);
        assert!(fake.has("d/a.jpg"));
        // A taken name is never replaced.
        let fake = Fake::with(&["bin/1", "d/a.jpg"]);
        let mut j = Journal::new();
        j.push(batch("del", vec![Op::Recycled { from: "d/a.jpg".into(), bin: Some("bin/1".into()) }]));
        let r = j.undo(&fake).unwrap();
        assert_eq!(r.done, 0);
        assert!(fake.has("bin/1"));
    }

    #[test]
    fn a_permanent_delete_blocks_undo_of_older_batches_once() {
        let fake = Fake::with(&["d/a.jpg"]);
        let mut j = Journal::new();
        j.push(batch("Moved 1 file", vec![mv("s/a.jpg", "d/a.jpg")]));
        j.push(batch("Deleted 1 file permanently", vec![Op::Deleted { path: "d/x.jpg".into() }]));
        let r = j.undo(&fake).unwrap();
        assert_eq!((r.label.as_str(), r.done), ("Deleted 1 file permanently", 0));
        assert!(r.skipped[0].1.contains("permanently"));
        assert!(fake.has("d/a.jpg"), "the older batch is untouched");
        assert_eq!(j.undo(&fake).unwrap().done, 1);
    }

    #[test]
    fn new_folder_undo_removes_it_only_when_empty() {
        let fake = Fake::with(&["d/New folder"]);
        let mut j = Journal::new();
        j.push(batch("New folder", vec![Op::CreatedFolder { path: "d/New folder".into() }]));
        assert_eq!(j.undo(&fake).unwrap().done, 1);
        assert!(!fake.has("d/New folder"));
        assert_eq!(j.redo(&fake).unwrap().done, 1);
        assert!(fake.has("d/New folder"));
        fake.files.borrow_mut().insert("d/New folder/a.jpg".into());
        let r = j.undo(&fake).unwrap();
        assert_eq!(r.done, 0);
        assert!(r.skipped[0].1.contains("not empty"));
    }

    #[test]
    fn changed_targets_are_skipped() {
        // d/a.jpg was deleted meanwhile; s/c.jpg's slot got occupied.
        let fake = Fake::with(&["d/b.jpg", "d/c.jpg", "s/c.jpg"]);
        let mut j = Journal::new();
        j.push(batch(
            "Moved 3",
            vec![mv("s/a.jpg", "d/a.jpg"), mv("s/b.jpg", "d/b.jpg"), mv("s/c.jpg", "d/c.jpg")],
        ));
        let r = j.undo(&fake).unwrap();
        assert_eq!(r.done, 1);
        assert_eq!(r.skipped.len(), 2);
        assert!(r.skipped.iter().any(|(f, _)| f == "d/a.jpg"));
        assert!(r.skipped.iter().any(|(f, _)| f == "s/c.jpg"));
        assert!(fake.has("s/b.jpg") && fake.has("d/c.jpg"));
        // only the undone op can be redone
        let r = j.redo(&fake).unwrap();
        assert_eq!((r.done, r.skipped.len()), (1, 0));
        assert!(fake.has("d/b.jpg"));
    }

    #[test]
    fn cap_50_and_push_clears_redo() {
        let fake = Fake::with(&["d/a.jpg"]);
        let mut j = Journal::new();
        j.push(batch("first", vec![mv("s/a.jpg", "d/a.jpg")]));
        j.undo(&fake).unwrap();
        assert!(j.can_redo());
        j.push(batch("second", vec![mv("x", "y")]));
        assert!(!j.can_redo());
        for i in 0..60 {
            j.push(batch(&format!("b{i}"), vec![mv("x", "y")]));
        }
        assert_eq!(j.undo.len(), CAP);
        assert_eq!(j.undo[0].meta.label, "b10");
        j.push(batch("empty", vec![]));
        assert_eq!(j.undo.len(), CAP);
        assert_eq!(j.undo.last().unwrap().meta.label, "b59");
    }

    #[test]
    fn case_only_rename_undo_and_redo() {
        let dir = tempfile::tempdir().unwrap();
        let (lower, upper) = (dir.path().join("a.jpg"), dir.path().join("A.jpg"));
        std::fs::write(&upper, b"x").unwrap();
        let names = || -> Vec<String> {
            std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        };
        let log = RefCell::new(Vec::new());
        let on_moved = |f: &Path, t: &Path| log.borrow_mut().push((f.to_path_buf(), t.to_path_buf()));
        let exec = RealExecutor::new(&on_moved);
        let mut j = Journal::new();
        j.push(batch("r", vec![Op::Renamed { from: lower.clone(), to: upper.clone() }]));
        let r = j.undo(&exec).unwrap();
        assert_eq!((r.done, r.skipped.len()), (1, 0), "{:?}", r.skipped);
        assert_eq!(names(), ["a.jpg"]);
        let r = j.redo(&exec).unwrap();
        assert_eq!((r.done, r.skipped.len()), (1, 0), "{:?}", r.skipped);
        assert_eq!(names(), ["A.jpg"]);
        assert_eq!(std::fs::read(&upper).unwrap(), b"x");
        assert_eq!(log.borrow().len(), 2);
    }

    #[test]
    fn redo_skip_names_the_blocking_path() {
        let mut j = Journal::new();
        j.push(batch("m", vec![mv("s/a.jpg", "d/a.jpg")]));
        j.undo(&Fake::with(&["d/a.jpg"])).unwrap();
        let r = j.redo(&Fake::with(&["s/a.jpg", "d/a.jpg"])).unwrap();
        assert_eq!(r.skipped.len(), 1);
        assert_eq!(r.skipped[0].0, "d/a.jpg");
    }

    #[test]
    fn real_executor_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let (a, moved) = (src.join("a.jpg"), dst.join("a (2).jpg"));
        std::fs::write(&moved, b"x").unwrap();
        let log = RefCell::new(Vec::new());
        let on_moved = |f: &Path, t: &Path| log.borrow_mut().push((f.to_path_buf(), t.to_path_buf()));
        let exec = RealExecutor::new(&on_moved);
        let mut j = Journal::new();
        j.push(batch("m", vec![Op::Moved { from: a.clone(), to: moved.clone() }]));
        assert_eq!(j.undo(&exec).unwrap().done, 1);
        assert!(a.exists() && !moved.exists());
        assert_eq!(*log.borrow(), vec![(moved.clone(), a.clone())]);
        // a taken target slot is reported, not overwritten
        std::fs::write(&moved, b"y").unwrap();
        assert_eq!(j.redo(&exec).unwrap().done, 0);
        assert_eq!(std::fs::read(&moved).unwrap(), b"y");
    }

    #[test]
    fn undo_of_a_merge_recreates_the_removed_source_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (gone, dst) = (dir.path().join("gone"), dir.path().join("dst"));
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("a.jpg"), b"a").unwrap();
        let exec = RealExecutor::new(&|_, _| {});
        let mut j = Journal::new();
        j.push(batch("m", vec![Op::Moved { from: gone.join("a.jpg"), to: dst.join("a.jpg") }]));
        let r = j.undo(&exec).unwrap();
        assert_eq!((r.done, r.skipped.len()), (1, 0), "{:?}", r.skipped);
        assert_eq!(std::fs::read(gone.join("a.jpg")).unwrap(), b"a");
    }
}
