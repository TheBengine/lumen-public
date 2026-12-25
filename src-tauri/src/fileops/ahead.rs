//! Copying several small files at once onto disks where that is faster (solid-state disks and network
//! shares; most of the time a small file takes is waiting for its flush). Larger files gain nothing
//! reliable from it and go one at a time. A batch still goes
//! through its items one by one, in order, on its own thread: names, conflicts, the Recycle Bin,
//! the journal and the removal of moved files are untouched. Only the slow part, writing and
//! flushing the hidden temp file, may have been done ahead of an item's turn. A file that could not
//! be copied ahead is copied the ordinary way when its turn comes, which also reports why.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, Metadata};
use std::os::windows::fs::MetadataExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::Scope;
use std::time::Duration;

use super::jobs::JobSink;
use super::transfer::{copy_flushed, discard, finish_tree_file, lookup, temp_path, SharedCopyFn, Stop, MAX_NAME_TRIES};
use crate::disk::{kind_of, DiskKind};
use crate::edit::output::{io_error, verbatim};
use crate::error::MediaError;

/// The largest file copied beside others. Measured in alternating pairs on a solid-state disk: always
/// faster for small files, uneven at 5 MB and no gain at 1 GB.
pub(super) const UP_TO: u64 = 1 << 20;
/// Files copied at the same time.
const AT_ONCE: usize = 4;
/// Files a batch is ahead of itself at most (being copied, or waiting for their turn).
const WINDOW: usize = 8;
/// How often a waiting batch reports progress and looks for Cancel.
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// How a transfer copies several files at once.
#[derive(Clone, Copy)]
pub struct Parallel<'a> {
    /// Files to copy at the same time from the folder to the other one (1: one after the other).
    pub at_once: &'a (dyn Fn(&Path, &Path) -> usize + Sync),
    /// The copy engine; called from several threads.
    pub copy: &'a SharedCopyFn<'a>,
}

/// [`AT_ONCE`] when neither disk has a head to move; a disk that does not say gets one at a time.
pub fn copies_at_once(from: &Path, to: &Path) -> usize {
    let many = |p| matches!(kind_of(p), DiskKind::Solid | DiskKind::Network);
    if many(from) && many(to) {
        AT_ONCE
    } else {
        1
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A flushed, hidden copy waiting for its final name; removed when dropped unless taken.
pub(super) struct Staged {
    tmp: Option<PathBuf>,
    pub bytes: u64,
    /// Bytes written for later items when this one's turn came (progress).
    pub others: u64,
    /// The source as it was when the copy began.
    source: Metadata,
}

impl Staged {
    /// The temp file, when the source (now `meta`) is still what was copied.
    pub fn take(mut self, meta: &Metadata) -> Option<PathBuf> {
        let s = &self.source;
        let same = (s.len(), s.last_write_time(), s.creation_time(), s.file_attributes())
            == (meta.len(), meta.last_write_time(), meta.creation_time(), meta.file_attributes());
        if same {
            self.tmp.take()
        } else {
            None
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(tmp) = &self.tmp {
            discard(tmp);
        }
    }
}

enum Outcome {
    Ready(Staged),
    DiskFull,
    /// Not copied ahead: its turn copies it.
    Later,
}

#[derive(Default)]
struct Work {
    queue: VecDeque<(usize, PathBuf)>,
    done: HashMap<usize, Outcome>,
    /// Workers copying a file now.
    busy: usize,
}

/// The copies a batch makes ahead of itself into one folder.
pub(super) struct Ahead<'a> {
    dir: &'a Path,
    copy: &'a SharedCopyFn<'a>,
    work: Mutex<Work>,
    changed: Condvar,
    stop: AtomicBool,
    /// Bytes written of files still being copied.
    writing: AtomicU64,
}

impl<'a> Ahead<'a> {
    pub fn new(dir: &'a Path, parallel: &Parallel<'a>) -> Self {
        Ahead { dir, copy: parallel.copy, work: Mutex::default(), changed: Condvar::new(), stop: AtomicBool::new(false), writing: AtomicU64::new(0) }
    }

    /// Bytes written that no finished item accounts for yet.
    fn unclaimed(&self) -> u64 {
        let ready: u64 = lock(&self.work).done.values().map(|o| if let Outcome::Ready(s) = o { s.bytes } else { 0 }).sum();
        ready + self.writing.load(Ordering::Relaxed)
    }

    fn worker(&self) {
        loop {
            let (item, src) = {
                let mut w = lock(&self.work);
                loop {
                    if self.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    match w.queue.pop_front() {
                        Some(next) => {
                            w.busy += 1;
                            break next;
                        }
                        None => w = self.changed.wait(w).unwrap_or_else(|e| e.into_inner()),
                    }
                }
            };
            let outcome = catch_unwind(AssertUnwindSafe(|| self.stage(&src))).unwrap_or(Outcome::Later);
            let mut w = lock(&self.work);
            w.busy -= 1;
            w.done.insert(item, outcome);
            drop(w);
            self.changed.notify_all();
        }
    }

    fn stage(&self, src: &Path) -> Outcome {
        let Some(name) = src.file_name() else { return Outcome::Later };
        let Ok(source) = fs::symlink_metadata(src) else { return Outcome::Later };
        // Only the plain case is worth doing early: a name that is taken may mean no copy at all.
        if !source.is_file() || !matches!(lookup(&self.dir.join(name)), Ok(None)) {
            return Outcome::Later;
        }
        let written = Written::new(&self.writing);
        let progress = |b: u64| {
            written.set(b);
            !self.stop.load(Ordering::Relaxed)
        };
        for k in 1..=MAX_NAME_TRIES {
            let tmp = temp_path(self.dir, name, k);
            match copy_flushed(self.copy, src, &source, &tmp, &progress) {
                Ok(Some(bytes)) => return Outcome::Ready(Staged { tmp: Some(tmp), bytes, others: 0, source }),
                Ok(None) => {}
                Err(Stop::Failed(MediaError::DiskFull)) => return Outcome::DiskFull,
                Err(_) => return Outcome::Later,
            }
        }
        Outcome::Later
    }
}

/// One file's part of a shared count of bytes being written; taken out again when dropped.
struct Written<'a> {
    total: &'a AtomicU64,
    mine: AtomicU64,
}

impl<'a> Written<'a> {
    fn new(total: &'a AtomicU64) -> Self {
        Written { total, mine: AtomicU64::new(0) }
    }
    fn set(&self, bytes: u64) {
        let before = self.mine.swap(bytes, Ordering::Relaxed);
        self.total.fetch_add(bytes.wrapping_sub(before), Ordering::Relaxed);
    }
}

impl Drop for Written<'_> {
    fn drop(&mut self) {
        self.set(0);
    }
}

/// The batch's side of [`Ahead`]: hands out work and collects it, item by item. Dropping it stops
/// the workers (also when the batch panics), so the scope they run in can end.
pub(super) struct Lead<'scope, 'env, 'a> {
    scope: &'scope Scope<'scope, 'env>,
    ahead: &'scope Ahead<'a>,
    workers: usize,
    /// The first item not looked at yet.
    next: usize,
    /// Whether each item looked at was handed out.
    given: Vec<bool>,
    /// The disk ran full: from here on, one at a time.
    given_up: bool,
}

impl<'scope, 'env, 'a> Lead<'scope, 'env, 'a> {
    pub fn new(scope: &'scope Scope<'scope, 'env>, ahead: &'scope Ahead<'a>) -> Self {
        Lead { scope, ahead, workers: 0, next: 0, given: Vec::new(), given_up: false }
    }

    /// The copy of item `i` of `files`, if it was made ahead; waits for it when it is on its way.
    /// `at_once(k)` is how many copies may run with item `k` among them.
    pub fn copy_of(&mut self, i: usize, files: &[PathBuf], at_once: &dyn Fn(usize) -> usize, job: &dyn JobSink) -> Option<Staged> {
        while !self.given_up && self.next < files.len().min(i + WINDOW) {
            let src = &files[self.next];
            let n = at_once(self.next);
            self.given.push(n > 1);
            if n > 1 {
                lock(&self.ahead.work).queue.push_back((self.next, src.clone()));
                if self.workers < n {
                    self.workers += 1;
                    let ahead = self.ahead;
                    self.scope.spawn(move || ahead.worker());
                }
                self.ahead.changed.notify_all();
            }
            self.next += 1;
        }
        if self.given_up || !self.given.get(i).copied().unwrap_or(false) {
            return None;
        }
        let mut w = lock(&self.ahead.work);
        let outcome = loop {
            if let Some(o) = w.done.remove(&i) {
                break o;
            }
            if job.cancelled() {
                return None;
            }
            w = self.ahead.changed.wait_timeout(w, LOOK_EVERY).unwrap_or_else(|e| e.into_inner()).0;
            drop(w);
            job.file_bytes(self.ahead.unclaimed());
            w = lock(&self.ahead.work);
        };
        drop(w);
        match outcome {
            Outcome::Ready(mut s) => {
                s.others = self.ahead.unclaimed();
                Some(s)
            }
            Outcome::Later => None,
            Outcome::DiskFull => {
                self.give_up();
                None
            }
        }
    }

    /// Stops the workers, waits for them and frees the space their copies took: the items left are
    /// copied one at a time, and only those that really do not fit fail.
    fn give_up(&mut self) {
        self.given_up = true;
        self.ahead.stop.store(true, Ordering::Relaxed);
        self.ahead.changed.notify_all();
        let mut w = lock(&self.ahead.work);
        w.queue.clear();
        while w.busy > 0 {
            w = self.ahead.changed.wait(w).unwrap_or_else(|e| e.into_inner());
        }
        // Dropping a copy removes it.
        w.done.clear();
    }
}

impl Drop for Lead<'_, '_, '_> {
    fn drop(&mut self) {
        let _w = lock(&self.ahead.work);
        self.ahead.stop.store(true, Ordering::Relaxed);
        self.ahead.changed.notify_all();
    }
}

/// Copies `files` (source, new path) of one folder tree, `at_once` at a time; the folders exist. Stops
/// at the first error or when the job is cancelled; the caller removes what was written. Returns
/// the bytes copied.
pub(super) fn copy_many(
    copy: &SharedCopyFn,
    at_once: usize,
    files: &[(PathBuf, PathBuf)],
    job: &dyn JobSink,
) -> Result<u64, Stop> {
    let (next, started) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (done, writing) = (AtomicU64::new(0), AtomicU64::new(0));
    let stop = AtomicBool::new(false);
    let failed: Mutex<Option<Stop>> = Mutex::new(None);
    let running = Mutex::new(at_once.min(files.len()));
    let ended = Condvar::new();
    let one = |from: &Path, to: &Path| -> Result<u64, Stop> {
        // As it is now, not as it was when the folder was listed.
        let meta = verbatim(from).and_then(fs::symlink_metadata).map_err(|e| io_error(e, "read", from))?;
        if !meta.is_file() {
            return Err(MediaError::Io(format!("{} changed during the copy", from.display())).into());
        }
        let written = Written::new(&writing);
        let progress = |b: u64| {
            written.set(b);
            !stop.load(Ordering::Relaxed)
        };
        let n = copy_flushed(copy, from, &meta, to, &progress)?
            .ok_or_else(|| MediaError::Io(format!("{} appeared during the copy", to.display())))?;
        finish_tree_file(from, &meta, to)?;
        done.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    };
    std::thread::scope(|s| {
        for _ in 0..at_once.min(files.len()) {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((from, to)) = files.get(i) else { break };
                    started.fetch_max(i, Ordering::Relaxed);
                    let r = catch_unwind(AssertUnwindSafe(|| one(from, to)))
                        .unwrap_or_else(|_| Err(MediaError::Io(format!("copying {} failed unexpectedly", from.display())).into()));
                    if let Err(e) = r {
                        // The first one is the reason; the others only stopped because of it.
                        lock(&failed).get_or_insert(e);
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                *lock(&running) -= 1;
                ended.notify_all();
            });
        }
        let mut reported = 0;
        let mut report = || {
            job.current(&files[started.load(Ordering::Relaxed)].0);
            let now = done.load(Ordering::Relaxed);
            job.copied(now - reported, writing.load(Ordering::Relaxed));
            reported = now;
        };
        let mut left = lock(&running);
        while *left > 0 {
            left = ended.wait_timeout(left, LOOK_EVERY).unwrap_or_else(|e| e.into_inner()).0;
            drop(left);
            if job.cancelled() {
                stop.store(true, Ordering::Relaxed);
            }
            report();
            left = lock(&running);
        }
        drop(left);
        report();
    });
    // Cancel is what the user asked for, whatever a file said while stopping.
    if job.cancelled() && (next.load(Ordering::Relaxed) < files.len() || lock(&failed).is_some()) {
        return Err(Stop::Cancelled);
    }
    match failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(e) => Err(e),
        None => Ok(done.into_inner()),
    }
}
