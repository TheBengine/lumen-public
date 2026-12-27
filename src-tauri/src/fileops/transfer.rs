//! Move and copy files and folders into a folder without ever overwriting anything by accident.
//!
//! A move within one volume is a rename (a whole folder too). Anything else copies with the
//! system copy engine (`CopyFile2`: alternate streams such as the Mark of the Web, attributes and
//! times come along; copies within a share stay on the server, ReFS clones blocks) into a hidden
//! temp name in the target folder, flushes it and renames it to its final name, so a failure never
//! leaves a half file or folder. A cross-volume move then deletes the source for good, as Explorer
//! does, but only after the copy is verified (sizes, and the content of files up to 64 MB).
//! Every final rename refuses to replace an existing file. Replace sends the replaced file to the
//! Recycle Bin first; a folder of the same name is merged into, file by file.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::{c_void, OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};

use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CopyFile2, CreateFileW, GetDiskFreeSpaceExW, COPYFILE2_CALLBACK_CHUNK_FINISHED, COPYFILE2_EXTENDED_PARAMETERS,
    COPYFILE2_MESSAGE, COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE,
    COPY_FILE_FAIL_IF_EXISTS, COPY_FILE_NO_BUFFERING, DELETE, FILE_ATTRIBUTE_ARCHIVE, FILE_FLAG_BACKUP_SEMANTICS, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
};
use xxhash_rust::xxh3::Xxh3;

use super::ahead::{self, Ahead, Lead, Parallel, Staged};
use super::jobs::JobSink;
#[cfg(test)]
use super::jobs::NoJob;
use super::journal::Op;
use super::{ConflictPolicy, FileResult};
use crate::edit::output::{
    create_temp, io_error, move_no_replace, numbered, remove_temp, set_attributes, split_counter, verbatim, wide,
    win32_io_error,
};
use crate::error::MediaError;
use crate::library::file_id::file_id;

/// Folder name of the Recycle Bin on every drive, lowercased.
const RECYCLE_BIN: &str = "$recycle.bin";
/// Numbered names tried for one "keep both" before giving up.
pub(super) const MAX_NAME_TRIES: u32 = 1000;
/// Win32 ERROR_NOT_SAME_DEVICE: a rename cannot cross volumes.
const ERROR_NOT_SAME_DEVICE: i32 = 17;
/// Win32 ERROR_REQUEST_ABORTED: `CopyFile2` stopped because the progress routine said so.
const ERROR_REQUEST_ABORTED: i32 = 1235;
const TEMP_SUFFIX: &str = ".lumen-tmp";
/// Files at least this big are copied without the system cache, as Explorer does for huge files.
const NO_BUFFERING_FROM: u64 = 256 << 20;
/// Files up to this size have their content compared before a moved source is deleted.
const VERIFY_CONTENT_UP_TO: u64 = 64 << 20;
/// Attributes `SetFileAttributesW` accepts (the others are set by the system).
const SETTABLE: u32 = FILE_ATTRIBUTE_READONLY.0
    | FILE_ATTRIBUTE_HIDDEN.0
    | FILE_ATTRIBUTE_SYSTEM.0
    | FILE_ATTRIBUTE_ARCHIVE.0
    | FILE_ATTRIBUTE_TEMPORARY.0
    | FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0;

/// The attributes a copy gets from its source. Not OFFLINE: copying an online-only file downloads
/// it, so the copy is here.
const COPIED: u32 = SETTABLE & !FILE_ATTRIBUTE_OFFLINE.0;

/// Why a cancelled file was not transferred (a `Skipped` reason).
pub const CANCELLED: &str = "cancelled";

/// Copies a file to a path that does not exist yet (`AlreadyExists` if it does), keeping its
/// streams, attributes and times. `progress(bytes written)` returns false to stop the copy.
pub type CopyFn<'a> = dyn Fn(&Path, &Path, &dyn Fn(u64) -> bool) -> io::Result<u64> + 'a;

/// A [`CopyFn`] that may be called from several threads.
pub type SharedCopyFn<'a> = dyn Fn(&Path, &Path, &dyn Fn(u64) -> bool) -> io::Result<u64> + Sync + 'a;

/// The side effects of a transfer, injected so tests can observe and force them.
pub struct Transfer<'a> {
    /// Called once per file or folder that left `from` and now lives at `to` (→ the library).
    pub on_moved: &'a dyn Fn(&Path, &Path),
    /// Sends a file to the Recycle Bin (the file a Replace replaces); returns its bin item.
    pub recycle: &'a dyn Fn(&Path) -> Result<Option<PathBuf>, MediaError>,
    /// Whether a file and a folder are on the same volume (a move is then a rename).
    pub same_volume: &'a dyn Fn(&Path, &Path) -> bool,
    pub copy_file: &'a CopyFn<'a>,
    /// Receives what was done, for the undo journal, in the order it happened.
    pub record: &'a dyn Fn(Op),
    pub job: &'a dyn JobSink,
    /// Copying several files at once, where the disks gain from it; None: one after the other.
    pub parallel: Option<Parallel<'a>>,
}

impl<'a> Transfer<'a> {
    /// The production seams: volume serial comparison and the system copy engine.
    pub fn real(
        on_moved: &'a dyn Fn(&Path, &Path),
        recycle: &'a dyn Fn(&Path) -> Result<Option<PathBuf>, MediaError>,
        record: &'a dyn Fn(Op),
        job: &'a dyn JobSink,
    ) -> Self {
        let parallel = Some(Parallel { at_once: &ahead::copies_at_once, copy: &copy2 });
        Transfer { on_moved, recycle, same_volume: &same_volume, copy_file: &copy2, record, job, parallel }
    }
}

/// Whether `file` and `dir` have the same volume serial number. When either cannot be read the
/// answer is no: the copy path is correct on any volume, only slower.
pub fn same_volume(file: &Path, dir: &Path) -> bool {
    match (file_id(file), file_id(dir)) {
        (Ok((a, _)), Ok((b, _))) => a == b,
        (Err(e), _) | (_, Err(e)) => {
            eprintln!(
                "lumen: could not compare the drives of {} and {} ({e}); copying instead of renaming",
                file.display(),
                dir.display()
            );
            false
        }
    }
}

struct CopyContext<'a> {
    progress: &'a dyn Fn(u64) -> bool,
}

unsafe extern "system" fn copy_progress(msg: *const COPYFILE2_MESSAGE, ctx: *const c_void) -> COPYFILE2_MESSAGE_ACTION {
    // SAFETY: CopyFile2 passes the message it owns and the context pointer given below, which
    // lives on the caller's stack for the whole call.
    let (msg, ctx) = unsafe { (&*msg, &*(ctx as *const CopyContext)) };
    if msg.Type != COPYFILE2_CALLBACK_CHUNK_FINISHED {
        return COPYFILE2_PROGRESS_CONTINUE;
    }
    // SAFETY: the union member matches the message type.
    let done = unsafe { msg.Info.ChunkFinished.uliTotalBytesTransferred };
    // A panic must not unwind into the system copy engine.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.progress)(done))) {
        Ok(true) => COPYFILE2_PROGRESS_CONTINUE,
        _ => COPYFILE2_PROGRESS_CANCEL,
    }
}

/// The system copy engine: `src` to the new file `dest`, with its alternate streams, attributes
/// and times. A stopped copy removes the partial file and fails with `Interrupted`.
pub fn copy2(src: &Path, dest: &Path, progress: &dyn Fn(u64) -> bool) -> io::Result<u64> {
    let len = fs::metadata(verbatim(src)?)?.len();
    let (s, d) = (wide(&verbatim(src)?), wide(&verbatim(dest)?));
    let mut flags = COPY_FILE_FAIL_IF_EXISTS;
    if len >= NO_BUFFERING_FROM {
        flags |= COPY_FILE_NO_BUFFERING;
    }
    let ctx = CopyContext { progress };
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: flags,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(copy_progress),
        pvCallbackContext: &ctx as *const CopyContext as *mut c_void,
    };
    // SAFETY: both paths are NUL-terminated buffers and `params`/`ctx` outlive the call.
    unsafe { CopyFile2(PCWSTR(s.as_ptr()), PCWSTR(d.as_ptr()), Some(&params)) }.map_err(|e| {
        let e = win32_io_error(e);
        if e.raw_os_error() == Some(ERROR_REQUEST_ABORTED) {
            io::Error::new(ErrorKind::Interrupted, CANCELLED)
        } else {
            e
        }
    })?;
    Ok(len)
}

/// Checks a move/copy target: an existing folder, not inside a Recycle Bin, that Lumen can create
/// files in. Returns its absolute path.
pub fn validate_target_dir(dir: &Path) -> Result<PathBuf, MediaError> {
    let abs = std::path::absolute(dir).map_err(|e| io_error(e, "find target folder", dir))?;
    let refuse_recycle_bin = |p: &Path| {
        let inside = p
            .components()
            .any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().to_lowercase() == RECYCLE_BIN));
        if inside {
            return Err(MediaError::Unsupported(format!(
                "target folder {} is inside the Recycle Bin",
                abs.display()
            )));
        }
        Ok(())
    };
    refuse_recycle_bin(&abs)?;
    let meta = fs::metadata(&abs).map_err(|e| io_error(e, "open target folder", &abs))?;
    if !meta.is_dir() {
        return Err(MediaError::Unsupported(format!("target {} is not a folder", abs.display())));
    }
    // A junction or link can lead into the Recycle Bin under another name.
    refuse_recycle_bin(&fs::canonicalize(&abs).map_err(|e| io_error(e, "open target folder", &abs))?)?;
    // Writable: create (and remove) a hidden temp file, as a transfer would.
    let (probe, file) = create_temp(&abs, &abs.join("lumen-write-check"))?;
    drop(file);
    remove_temp(&probe);
    Ok(abs)
}

/// Moves `files` (and folders) into `target_dir`. Fails as a whole only when the target folder is
/// unusable or has too little space; otherwise each item gets its own result, and a full disk
/// fails the rest without trying them.
pub fn move_files(
    t: &Transfer,
    files: &[PathBuf],
    target_dir: &Path,
    policy: ConflictPolicy,
) -> Result<Vec<FileResult>, MediaError> {
    Ok(transfer_items(t, Kind::Move, files, target_dir, policy)?.into_iter().map(|i| i.result).collect())
}

/// Copies `files` (and folders) into `target_dir`; see [`move_files`]. A copy into the item's own
/// folder keeps both, whatever the policy.
pub fn copy_files(
    t: &Transfer,
    files: &[PathBuf],
    target_dir: &Path,
    policy: ConflictPolicy,
) -> Result<Vec<FileResult>, MediaError> {
    Ok(transfer_items(t, Kind::Copy, files, target_dir, policy)?.into_iter().map(|i| i.result).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Move,
    Copy,
}

/// One item of a batch: its result, whether it is a folder, and whether it was moved or copied in
/// part although its result is not `Done` (a merge or a cross-drive folder move that stopped
/// half way: what did move is journaled and followed, the rest stayed).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub result: FileResult,
    pub folder: bool,
    pub partial: bool,
}

/// [`move_files`] or [`copy_files`], with what each item was and whether it got done in part.
pub fn transfer_items(
    t: &Transfer,
    kind: Kind,
    files: &[PathBuf],
    target_dir: &Path,
    policy: ConflictPolicy,
) -> Result<Vec<Item>, MediaError> {
    batch(t, kind, files, target_dir, policy)
}

/// Why a transfer stopped: the job was cancelled, or an error.
pub(super) enum Stop {
    Cancelled,
    Failed(MediaError),
}

impl From<MediaError> for Stop {
    fn from(e: MediaError) -> Self {
        Stop::Failed(e)
    }
}

/// Where a file ended up, or why it stopped without an error (a conflict or a skip).
type Step = Result<PathBuf, FileResult>;

/// The drive or share a path is on, for the free-space estimate (`c:`, `\\server\share`).
fn root_key(p: &Path) -> Option<String> {
    let abs = std::path::absolute(p).ok()?;
    match abs.components().next()? {
        Component::Prefix(px) => Some(match px.kind() {
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => format!("{}:", (l as char).to_ascii_lowercase()),
            Prefix::UNC(s, h) | Prefix::VerbatimUNC(s, h) => {
                format!(r"\\{}\{}", s.to_string_lossy(), h.to_string_lossy()).to_lowercase()
            }
            _ => return None,
        }),
        _ => None,
    }
}

/// Bytes of a file, or of everything in a folder (links are not followed); `meta` is `p`'s own.
fn tree_bytes(p: &Path, meta: &Metadata) -> u64 {
    if !meta.is_dir() {
        return if meta.is_file() { meta.len() } else { 0 };
    }
    let mut total = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = verbatim(&dir).and_then(fs::read_dir) else { continue };
        for e in entries.flatten() {
            match e.file_type() {
                Ok(ft) if ft.is_dir() => stack.push(dir.join(e.file_name())),
                Ok(ft) if ft.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}

/// Free bytes the user may write in `dir`; None when it cannot be read.
fn free_space(dir: &Path) -> Option<u64> {
    let p = wide(&verbatim(dir).ok()?);
    let mut free = 0u64;
    // SAFETY: a NUL-terminated buffer and a valid out-pointer.
    match unsafe { GetDiskFreeSpaceExW(PCWSTR(p.as_ptr()), Some(&mut free), None, None) } {
        Ok(()) => Some(free),
        Err(e) => {
            eprintln!("lumen: could not read the free space of {}: {e}", dir.display());
            None
        }
    }
}

fn batch(
    t: &Transfer,
    kind: Kind,
    files: &[PathBuf],
    target_dir: &Path,
    policy: ConflictPolicy,
) -> Result<Vec<Item>, MediaError> {
    let dir = validate_target_dir(target_dir)?;
    // One look at each item: whether it is a folder, and what has to be copied (a rename within a
    // volume costs nothing), checked against the free space before anything is touched, as
    // Explorer does, and the job's byte total.
    let target_root = root_key(&dir);
    let metas: Vec<Option<Metadata>> = files.iter().map(|f| fs::symlink_metadata(f).ok()).collect();
    let need: u64 = files
        .iter()
        .zip(&metas)
        .filter(|(f, _)| kind == Kind::Copy || root_key(f) != target_root)
        .map(|(f, m)| m.as_ref().map_or(0, |m| tree_bytes(f, m)))
        .sum();
    t.job.total(files.len() as u64, need);
    if need > 0 {
        if let Some(free) = free_space(&dir) {
            if need > free {
                eprintln!("lumen: {need} bytes do not fit in {} ({free} free)", dir.display());
                return Err(MediaError::DiskFull);
            }
        }
    }
    // Which items are worth copying before their turn: small files. A rename needs no copy, and a folder
    // copies its own files at once. Asked once per source folder (batches come from one or two).
    let asked: RefCell<Option<(PathBuf, usize)>> = RefCell::new(None);
    let at_once = |i: usize| {
        let src = &files[i];
        if !metas[i].as_ref().is_some_and(|m| m.is_file() && m.len() <= ahead::UP_TO) {
            return 1;
        }
        let (Some(p), Some(from)) = (t.parallel, src.parent()) else { return 1 };
        if let Some((folder, n)) = &*asked.borrow() {
            if folder == from {
                return *n;
            }
        }
        let n = if kind == Kind::Move && (t.same_volume)(src, &dir) { 1 } else { (p.at_once)(from, &dir) };
        asked.replace(Some((from.to_path_buf(), n)));
        n
    };
    match t.parallel {
        Some(p) if files.len() > 1 => {
            let ahead = Ahead::new(&dir, &p);
            std::thread::scope(|scope| {
                let mut lead = Lead::new(scope, &ahead);
                Ok(run_items(t, kind, files, &metas, &dir, policy, &mut |i| lead.copy_of(i, files, &at_once, t.job)))
            })
        }
        _ => Ok(run_items(t, kind, files, &metas, &dir, policy, &mut |_| None)),
    }
}

/// The batch itself: the items one by one, in order. `copy_of(i)` is item `i`'s copy when it was
/// made ahead of its turn.
fn run_items(
    t: &Transfer,
    kind: Kind,
    files: &[PathBuf],
    metas: &[Option<Metadata>],
    dir: &Path,
    policy: ConflictPolicy,
    copy_of: &mut dyn FnMut(usize) -> Option<Staged>,
) -> Vec<Item> {
    let mut out = Vec::with_capacity(files.len());
    let mut disk_full = false;
    // Where this batch has put files: a later file of the same name must never replace them.
    let mut placed = HashSet::new();
    for (i, (src, meta)) in files.iter().zip(metas).enumerate() {
        let from = || src.to_string_lossy().into_owned();
        // Whether this item moved or copied anything (a merge journals each item it moves).
        let touched = Cell::new(false);
        let record = |op: Op| {
            if matches!(op, Op::Moved { .. } | Op::Copied { .. }) {
                touched.set(true);
            }
            (t.record)(op)
        };
        let item_t = Transfer { record: &record, ..*t };
        let r = if disk_full {
            FileResult::Failed { from: from(), error: MediaError::DiskFull }
        } else if t.job.cancelled() {
            FileResult::skipped_because(from(), CANCELLED)
        } else {
            t.job.current(src);
            let staged = copy_of(i);
            // Cancelled while it was waited for.
            if t.job.cancelled() {
                FileResult::skipped_because(from(), CANCELLED)
            } else {
                transfer_one(&item_t, kind, src, dir, policy, &placed, staged)
            }
        };
        t.job.item_done();
        disk_full |= matches!(r, FileResult::Failed { error: MediaError::DiskFull, .. });
        if let FileResult::Done { to, .. } = &r {
            placed.insert(to.to_lowercase());
        }
        let partial = touched.get() && !matches!(r, FileResult::Done { .. });
        out.push(Item { result: r, folder: meta.as_ref().is_some_and(|m| m.is_dir()), partial });
    }
    out
}

fn transfer_one(
    t: &Transfer,
    kind: Kind,
    src: &Path,
    dir: &Path,
    policy: ConflictPolicy,
    placed: &HashSet<String>,
    staged: Option<Staged>,
) -> FileResult {
    let from = src.to_string_lossy().into_owned();
    let recycled = Cell::new(None);
    let result = match transfer(t, kind, src, dir, policy, placed, &recycled, staged) {
        Ok(Ok(to)) => FileResult::Done { from, to: to.to_string_lossy().into_owned() },
        Ok(Err(stopped)) => stopped,
        Err(Stop::Cancelled) => FileResult::skipped_because(from, CANCELLED),
        Err(Stop::Failed(error)) => match recycled.take() {
            Some(replaced) => FileResult::Failed { from, error: note_replaced(error, &replaced) },
            None => FileResult::Failed { from, error },
        },
    };
    if let FileResult::Failed { error, .. } = &result {
        eprintln!("lumen: {kind:?} of {} into {} failed: {error}", src.display(), dir.display());
    }
    result
}

/// `recycled` holds the file a Replace sent to the Recycle Bin until this file has taken its place;
/// `staged` is the copy of `src` made ahead of its turn, which is removed again when it is not used.
#[allow(clippy::too_many_arguments)]
fn transfer(
    t: &Transfer,
    kind: Kind,
    src: &Path,
    dir: &Path,
    mut policy: ConflictPolicy,
    placed: &HashSet<String>,
    recycled: &Cell<Option<PathBuf>>,
    staged: Option<Staged>,
) -> Result<Step, Stop> {
    let from = || src.to_string_lossy().into_owned();
    let meta = fs::symlink_metadata(src).map_err(|e| io_error(e, "read", src))?;
    let is_dir = meta.is_dir();
    if !is_dir && !meta.is_file() {
        return Ok(Err(FileResult::skipped_because(from(), "links are not moved or copied")));
    }
    let name =
        src.file_name().ok_or_else(|| MediaError::Unsupported(format!("{} has no file name", src.display())))?;
    let abs = std::path::absolute(src).map_err(|e| io_error(e, "find", src))?;
    if is_dir {
        let (s, d) = (path_key(&abs)?, path_key(dir)?);
        if d == s || d.starts_with(&format!("{s}\\")) {
            return Err(MediaError::Unsupported(format!("{} cannot go into itself", src.display())).into());
        }
    }
    let in_place = match abs.parent() {
        Some(parent) => path_key(parent)? == path_key(dir)?,
        None => false,
    };
    if in_place {
        match kind {
            Kind::Move => return Ok(Err(FileResult::skipped(from()))),
            Kind::Copy => policy = ConflictPolicy::KeepBoth,
        }
    }

    let mut dest = dir.join(name);
    let mut names = if is_dir { Names::whole(&dest) } else { Names::after(&dest) };
    let mut replace = false;
    if let Some(existing) = lookup(&dest)? {
        // The source itself under another spelling of its folder (a junction, a short name).
        if same_file(src, &dest) {
            match kind {
                Kind::Move => return Ok(Err(FileResult::skipped(from()))),
                Kind::Copy => policy = ConflictPolicy::KeepBoth,
            }
        }
        // A file this batch just put there (two sources of the same name): never replace or skip
        // in its favour silently; keep both, or let the user decide.
        if placed.contains(&dest.to_string_lossy().to_lowercase()) && policy != ConflictPolicy::KeepBoth {
            return Ok(Err(FileResult::Conflict { from: from(), existing: dest.to_string_lossy().into_owned() }));
        }
        policy = policy.for_clash(src, &meta, &dest, &existing);
        match policy {
            ConflictPolicy::Ask => {
                return Ok(Err(FileResult::Conflict { from: from(), existing: dest.to_string_lossy().into_owned() }))
            }
            ConflictPolicy::Skip => return Ok(Err(FileResult::skipped(from()))),
            ConflictPolicy::KeepBoth => dest = names.next_free()?,
            // A folder of the same name: merge, as Explorer does.
            ConflictPolicy::Replace if is_dir && existing.is_dir() => return merge(t, kind, src, &dest),
            ConflictPolicy::Replace if is_dir || !existing.is_file() => {
                return Err(MediaError::Unsupported(format!(
                    "{} is in the way and cannot be replaced by a {}",
                    dest.display(),
                    if is_dir { "folder" } else { "file" }
                ))
                .into())
            }
            ConflictPolicy::Replace => replace = true,
            // Resolved by `for_clash` above.
            ConflictPolicy::SkipIdentical | ConflictPolicy::ReplaceIfNewer | ConflictPolicy::ReplaceIfLarger => {
                return Ok(Err(FileResult::Conflict { from: from(), existing: dest.to_string_lossy().into_owned() }))
            }
        }
    }

    if kind == Kind::Move && (t.same_volume)(src, dir) {
        if replace {
            // A locked or protected source fails here, before the file it would replace is touched.
            check_movable(src)?;
            recycle_replaced(t, &dest)?;
            recycled.set(Some(dest.clone()));
            replace = false;
        }
        match rename_in(src, dest, policy, &mut names, &from)? {
            Renamed::Done(step) => {
                if let Ok(to) = &step {
                    (t.on_moved)(src, to);
                    (t.record)(Op::Moved { from: src.to_path_buf(), to: to.clone() });
                }
                return Ok(step);
            }
            // Same serial number but not the same volume after all: copy instead.
            Renamed::NotSameDevice(d) => dest = d,
        }
    }

    if is_dir {
        let (to, stats) = match copy_dir_in(t, src, dir, dest, policy, &mut names, &from)? {
            Ok(done) => done,
            Err(stopped) => return Ok(Err(stopped)),
        };
        match kind {
            Kind::Move => {
                remove_source_tree(src, &to, &stats).map_err(|e| e.follow(t, src, &to, true))?;
                (t.on_moved)(src, &to);
                (t.record)(Op::Moved { from: src.to_path_buf(), to: to.clone() });
            }
            Kind::Copy => (t.record)(Op::Copied { created: to.clone(), bin: None }),
        }
        return Ok(Ok(to));
    }

    let to = match copy_in(t, src, &meta, dir, dest, policy, &mut names, replace, recycled, &from, staged)? {
        Ok(to) => to,
        stopped => return Ok(stopped),
    };
    // The copy has taken the replaced file's place.
    recycled.set(None);
    match kind {
        Kind::Move => {
            remove_source(src, &to)?;
            (t.on_moved)(src, &to);
            (t.record)(Op::Moved { from: src.to_path_buf(), to: to.clone() });
        }
        Kind::Copy => (t.record)(Op::Copied { created: to.clone(), bin: None }),
    }
    Ok(Ok(to))
}

/// Sends the file a Replace replaces to the Recycle Bin and journals it (undo takes it back out).
fn recycle_replaced(t: &Transfer, dest: &Path) -> Result<(), MediaError> {
    let bin = (t.recycle)(dest)?;
    (t.record)(Op::Recycled { from: dest.to_path_buf(), bin });
    Ok(())
}

/// Merges the folder `src` into the existing folder `dest`: each item goes in with Replace (files
/// of the same name are replaced, folders merged). A moved `src` is removed once it is empty.
fn merge(t: &Transfer, kind: Kind, src: &Path, dest: &Path) -> Result<Step, Stop> {
    let v = verbatim(src).map_err(|e| io_error(e, "read", src))?;
    let mut children: Vec<PathBuf> = fs::read_dir(&v)
        .map_err(|e| io_error(e, "read", src))?
        .map(|e| e.map(|e| src.join(e.file_name())).map_err(|e| io_error(e, "read", src)))
        .collect::<Result<_, _>>()?;
    children.sort();
    let mut placed = HashSet::new();
    let mut failed: Vec<String> = Vec::new();
    for child in &children {
        if t.job.cancelled() {
            return Err(Stop::Cancelled);
        }
        match transfer_one(t, kind, child, dest, ConflictPolicy::Replace, &placed, None) {
            FileResult::Done { to, .. } => {
                placed.insert(to.to_lowercase());
            }
            FileResult::Skipped { reason: Some(r), .. } if r == CANCELLED => return Err(Stop::Cancelled),
            FileResult::Skipped { .. } => {}
            FileResult::Failed { error, .. } => failed.push(error.to_string()),
            other => failed.push(format!("{other:?}")),
        }
    }
    if let Some(first) = failed.first() {
        return Err(MediaError::Io(format!(
            "{} of {} items of {} could not go into {} ({first})",
            failed.len(),
            children.len(),
            src.display(),
            dest.display()
        ))
        .into());
    }
    if kind == Kind::Move {
        if let Err(e) = remove_folder(&v) {
            eprintln!("lumen: merged {} into {} but could not remove it: {e}", src.display(), dest.display());
        }
    }
    Ok(Ok(dest.to_path_buf()))
}

/// Removes the source of a cross-drive move once its copy is in place, for good, as Explorer does,
/// but only after the copy is checked: the same size, and for files up to 64 MB the same content.
/// An error names the copy, which is kept (and so is the original).
fn remove_source(src: &Path, copy: &Path) -> Result<(), MediaError> {
    let kept = |why: String| {
        MediaError::Io(format!("copied, but the original could not be removed ({why}); the copy is {}", copy.display()))
    };
    let len = |p: &Path| verbatim(p).and_then(fs::metadata).map(|m| m.len()).map_err(|e| kept(e.to_string()));
    let (src_len, copy_len) = (len(src)?, len(copy)?);
    if src_len != copy_len {
        return Err(kept(format!("the copy has {copy_len} bytes, the original {src_len}")));
    }
    if src_len <= VERIFY_CONTENT_UP_TO && content_hash(src).map_err(kept)? != content_hash(copy).map_err(kept)? {
        return Err(kept("the copy's content differs".into()));
    }
    remove_permanently(src).map_err(|e| kept(e.to_string()))
}

/// xxh3 of a file's bytes.
fn content_hash(p: &Path) -> Result<u64, String> {
    let mut f = verbatim(p).and_then(fs::File::open).map_err(|e| format!("read {}: {e}", p.display()))?;
    let mut h = Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match f.read(&mut buf) {
            Ok(0) => return Ok(h.digest()),
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("read {}: {e}", p.display())),
        }
    }
}

/// Deletes a file, or a folder with everything in it, for good. Read-only files go too (cameras
/// mark protected shots read-only); links inside a folder are removed, never followed.
pub fn remove_permanently(p: &Path) -> Result<(), MediaError> {
    let v = verbatim(p).map_err(|e| io_error(e, "delete", p))?;
    let meta = fs::symlink_metadata(&v).map_err(|e| io_error(e, "delete", p))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return remove_entry(&v, &meta).map_err(|e| io_error(e, "delete", p));
    }
    // Post-order: a folder is removed after what is in it.
    let mut stack = vec![(v.clone(), false)];
    while let Some((dir, visited)) = stack.pop() {
        if visited {
            remove_folder(&dir).map_err(|e| io_error(e, "delete", &dir))?;
            continue;
        }
        stack.push((dir.clone(), true));
        for e in fs::read_dir(&dir).map_err(|e| io_error(e, "read", &dir))? {
            let e = e.map_err(|e| io_error(e, "read", &dir))?;
            let path = e.path();
            let m = fs::symlink_metadata(&path).map_err(|e| io_error(e, "read", &path))?;
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push((path, false));
            } else {
                remove_entry(&path, &m).map_err(|e| io_error(e, "delete", &path))?;
            }
        }
    }
    Ok(())
}

fn remove_entry(p: &Path, meta: &Metadata) -> io::Result<()> {
    without_readonly(p, meta.file_attributes(), || {
        // A link to a folder is removed as a folder (the link only, never its target).
        if meta.is_dir() || (meta.file_type().is_symlink() && meta.file_attributes() & 0x10 != 0) {
            fs::remove_dir(p)
        } else {
            fs::remove_file(p)
        }
    })
}

/// Removes the empty folder `p`, read-only or not. Explorer marks every folder it customizes
/// (a desktop.ini, an icon, a folder type) read-only, and RemoveDirectory refuses those.
pub(super) fn remove_folder(p: &Path) -> io::Result<()> {
    let attrs = fs::symlink_metadata(p)?.file_attributes();
    without_readonly(p, attrs, || fs::remove_dir(p))
}

/// Runs `remove` on `p`, whose attributes are `attrs`, with READONLY cleared first when it is set
/// (deletes refuse read-only entries); should `remove` fail, `p` is marked read-only again.
fn without_readonly(p: &Path, attrs: u32, remove: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    if attrs & FILE_ATTRIBUTE_READONLY.0 == 0 {
        return remove();
    }
    set_attributes(p, FILE_FLAGS_AND_ATTRIBUTES(normal_or(attrs & SETTABLE & !FILE_ATTRIBUTE_READONLY.0)))?;
    remove().inspect_err(|_| {
        if let Err(e) = set_attributes(p, FILE_FLAGS_AND_ATTRIBUTES(attrs & SETTABLE)) {
            eprintln!("lumen: could not mark {} read-only again: {e}", p.display());
        }
    })
}

/// Whether `attrs` has READONLY.
fn read_only(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_READONLY.0 != 0
}

/// `attrs`, or NORMAL when none is set (SetFileAttributes wants one).
fn normal_or(attrs: u32) -> u32 {
    if attrs == 0 {
        FILE_ATTRIBUTE_NORMAL.0
    } else {
        attrs
    }
}

/// Moves one file or folder to the exact path `dest` (a different name is fine), never replacing
/// anything: a rename on one volume, copy then removal of the source across volumes, as
/// [`move_files`] does. A taken `dest` is an error. A missing folder of `dest` is created again (a
/// merged folder that was removed). Calls `on_moved` once it lives at `dest`. Used by undo.
pub fn move_exact(t: &Transfer, src: &Path, dest: &Path) -> Result<(), MediaError> {
    let from = || src.to_string_lossy().into_owned();
    let dir = dest.parent().ok_or_else(|| MediaError::Unsupported(format!("{} has no folder", dest.display())))?;
    if lookup(dir)?.is_none() {
        let v = verbatim(dir).map_err(|e| io_error(e, "create", dir))?;
        fs::create_dir_all(v).map_err(|e| io_error(e, "create", dir))?;
    }
    let mut names = Names::after(dest);
    let taken_err = |s: FileResult| match s {
        FileResult::Conflict { existing, .. } => MediaError::Io(format!("{existing} already exists")),
        other => MediaError::Io(format!("could not move {}: {other:?}", src.display())),
    };
    let stop = |s: Stop| match s {
        Stop::Cancelled => MediaError::Io(format!("moving {} was cancelled", src.display())),
        Stop::Failed(e) => e,
    };
    // Only the case of the name changes: the same file, so go through a temp name.
    if path_key(src)? == path_key(dest)? {
        let tmp = super::rename::move_to_temp(src)?;
        if let Err(e) = move_no_replace(&tmp, dest) {
            let cause = io_error(e, "rename", src);
            return Err(match move_no_replace(&tmp, src) {
                Ok(()) => cause,
                Err(_) => MediaError::Io(format!("{cause}; {} is stuck at {}", src.display(), tmp.display())),
            });
        }
        (t.on_moved)(src, dest);
        return Ok(());
    }
    let mut target = dest.to_path_buf();
    if (t.same_volume)(src, dir) {
        match rename_in(src, target, ConflictPolicy::Ask, &mut names, &from)? {
            Renamed::Done(Ok(to)) => {
                (t.on_moved)(src, &to);
                return Ok(());
            }
            Renamed::Done(Err(stopped)) => return Err(taken_err(stopped)),
            Renamed::NotSameDevice(d) => target = d,
        }
    }
    let meta = fs::symlink_metadata(src).map_err(|e| io_error(e, "read", src))?;
    if meta.is_dir() {
        let mut names = Names::whole(&target);
        let (to, stats) = match copy_dir_in(t, src, dir, target, ConflictPolicy::Ask, &mut names, &from).map_err(stop)? {
            Ok(done) => done,
            Err(stopped) => return Err(taken_err(stopped)),
        };
        remove_source_tree(src, &to, &stats).map_err(|e| e.follow(t, src, &to, false))?;
        (t.on_moved)(src, &to);
        return Ok(());
    }
    let step = copy_in(t, src, &meta, dir, target, ConflictPolicy::Ask, &mut names, false, &Cell::new(None), &from, None)
        .map_err(stop)?;
    let to = step.map_err(taken_err)?;
    remove_source(src, &to)?;
    (t.on_moved)(src, &to);
    Ok(())
}

enum Renamed {
    Done(Step),
    NotSameDevice(PathBuf),
}

/// Renames `src` to `dest` without replacing anything; a name taken meanwhile is a conflict.
fn rename_in(
    src: &Path,
    mut dest: PathBuf,
    policy: ConflictPolicy,
    names: &mut Names,
    from: &dyn Fn() -> String,
) -> Result<Renamed, MediaError> {
    loop {
        match move_no_replace(src, &dest) {
            Ok(()) => return Ok(Renamed::Done(Ok(dest))),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => match taken(policy, names, &dest, from)? {
                Ok(next) => dest = next,
                stopped => return Ok(Renamed::Done(stopped)),
            },
            Err(e) if e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE) => return Ok(Renamed::NotSameDevice(dest)),
            Err(e) => return Err(io_error(e, "move", src)),
        }
    }
}

/// `.<name>[.k].lumen-tmp` in `dir`: hidden temp names never shown as the real file.
pub(super) fn temp_path(dir: &Path, name: &OsStr, k: u32) -> PathBuf {
    let mut n = OsString::from(".");
    n.push(name);
    if k > 1 {
        n.push(format!(".{k}"));
    }
    n.push(TEMP_SUFFIX);
    dir.join(n)
}

/// Copies one file to the new path `dst` and makes it durable: flushed to disk with the source's
/// modified time, all its attributes but READONLY (added once it has its final name), and hidden
/// until then. `Ok(None)` when `dst` exists already. A failed or cancelled copy leaves nothing.
fn copy_file_flushed(t: &Transfer, src: &Path, meta: &Metadata, dst: &Path) -> Result<Option<u64>, Stop> {
    let progress = |b: u64| {
        t.job.file_bytes(b);
        !t.job.cancelled()
    };
    let copied = copy_flushed(t.copy_file, src, meta, dst, &progress)?;
    if let Some(n) = copied {
        t.job.add_bytes(n);
    }
    Ok(copied)
}

/// [`copy_file_flushed`] with `copy`, whose `progress` returns false to cancel.
pub(super) fn copy_flushed(copy: &CopyFn, src: &Path, meta: &Metadata, dst: &Path, progress: &dyn Fn(u64) -> bool) -> Result<Option<u64>, Stop> {
    let n = match copy(src, dst, progress) {
        Ok(n) => n,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
        Err(e) => {
            discard(dst);
            if e.kind() == ErrorKind::Interrupted || !progress(0) {
                return Err(Stop::Cancelled);
            }
            return Err(io_error(e, "copy", src).into());
        }
    };
    let attrs = meta.file_attributes() & COPIED;
    let finish = || -> io::Result<()> {
        // Writable for the flush, hidden until it is published.
        set_attributes(dst, FILE_FLAGS_AND_ATTRIBUTES((attrs & !FILE_ATTRIBUTE_READONLY.0) | FILE_ATTRIBUTE_HIDDEN.0))?;
        let f = fs::OpenOptions::new().write(true).open(verbatim(dst)?)?;
        // sync_all: the data is on disk before the name appears, so a crash never leaves a half file.
        f.set_modified(meta.modified()?)?;
        f.sync_all()
    };
    if let Err(e) = finish() {
        discard(dst);
        return Err(io_error(e, "copy", src).into());
    }
    Ok(Some(n))
}

/// Gives a file inside a copied folder its attributes (the folder around it is still hidden).
pub(super) fn finish_tree_file(src: &Path, meta: &Metadata, dst: &Path) -> Result<(), MediaError> {
    let attrs = meta.file_attributes() & COPIED;
    set_attributes(dst, FILE_FLAGS_AND_ATTRIBUTES(normal_or(attrs))).map_err(|e| io_error(e, "copy", src))
}

/// Removes a temp file or folder left by a failed copy; failures are logged.
pub(super) fn discard(p: &Path) {
    match fs::symlink_metadata(p) {
        Ok(_) => {
            if let Err(e) = remove_permanently(p) {
                eprintln!("lumen: could not remove temp {}: {e}", p.display());
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => eprintln!("lumen: could not check temp {}: {e}", p.display()),
    }
}

/// Copies `src` into a hidden temp file in `dir` (see [`copy_file_flushed`]), recycles the file it
/// replaces (if `replace`) and renames it to `dest` without replacing anything. The temp file is
/// removed unless it became the copy.
#[allow(clippy::too_many_arguments)]
fn copy_in(
    t: &Transfer,
    src: &Path,
    meta: &Metadata,
    dir: &Path,
    dest: PathBuf,
    policy: ConflictPolicy,
    names: &mut Names,
    replace: bool,
    recycled: &Cell<Option<PathBuf>>,
    from: &dyn Fn() -> String,
    staged: Option<Staged>,
) -> Result<Step, Stop> {
    let name = dest.file_name().unwrap_or_else(|| OsStr::new("file")).to_os_string();
    let mut tmp = staged.and_then(|s| {
        let (bytes, others) = (s.bytes, s.others);
        s.take(meta).inspect(|_| t.job.copied(bytes, others))
    });
    for k in 1..=MAX_NAME_TRIES {
        if tmp.is_some() {
            break;
        }
        let candidate = temp_path(dir, &name, k);
        if copy_file_flushed(t, src, meta, &candidate)?.is_some() {
            tmp = Some(candidate);
        }
    }
    let tmp = tmp.ok_or_else(|| MediaError::Io(format!("no free temp name for {} in {}", dest.display(), dir.display())))?;
    let attrs = meta.file_attributes() & COPIED;
    let result = set_attributes(&tmp, FILE_FLAGS_AND_ATTRIBUTES(normal_or(attrs & !FILE_ATTRIBUTE_READONLY.0)))
        .map_err(|e| io_error(e, "unhide", &tmp))
        .and_then(|()| {
            if replace {
                recycle_replaced(t, &dest)?;
                recycled.set(Some(dest.clone()));
            }
            Ok(())
        })
        .and_then(|()| publish(&tmp, dest, policy, names, from));
    match &result {
        Ok(Ok(to)) => {
            if attrs & FILE_ATTRIBUTE_READONLY.0 != 0 {
                if let Err(e) = set_attributes(to, FILE_FLAGS_AND_ATTRIBUTES(attrs)) {
                    eprintln!("lumen: could not make the copy {} read-only like its original: {e}", to.display());
                }
            }
        }
        _ => discard(&tmp),
    }
    Ok(result?)
}

/// What a folder copy contained.
struct TreeStats {
    files: u64,
    bytes: u64,
    /// Links inside, which are not copied.
    links: u64,
}

/// Copies the folder `src` into a hidden temp folder in `dir`, then renames that to `dest`
/// (another free name with KeepBoth). Nothing is left behind when it fails or is cancelled.
fn copy_dir_in(
    t: &Transfer,
    src: &Path,
    dir: &Path,
    dest: PathBuf,
    policy: ConflictPolicy,
    names: &mut Names,
    from: &dyn Fn() -> String,
) -> Result<Result<(PathBuf, TreeStats), FileResult>, Stop> {
    let name = dest.file_name().unwrap_or_else(|| OsStr::new("folder")).to_os_string();
    let mut tmp = None;
    for k in 1..=MAX_NAME_TRIES {
        let candidate = temp_path(dir, &name, k);
        let v = verbatim(&candidate).map_err(|e| io_error(e, "create", &candidate))?;
        match fs::create_dir(&v) {
            Ok(()) => {
                tmp = Some(candidate);
                break;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(e, "create", &candidate).into()),
        }
    }
    let tmp = tmp.ok_or_else(|| MediaError::Io(format!("no free temp name for {} in {}", dest.display(), dir.display())))?;
    let result = (|| -> Result<Result<(PathBuf, TreeStats), FileResult>, Stop> {
        set_attributes(&tmp, FILE_ATTRIBUTE_HIDDEN).map_err(|e| io_error(e, "hide", &tmp))?;
        let stats = copy_tree(t, src, &tmp)?;
        let attrs = fs::symlink_metadata(verbatim(src).map_err(|e| io_error(e, "read", src))?)
            .map(|m| m.file_attributes() & COPIED & !FILE_ATTRIBUTE_READONLY.0)
            .unwrap_or(0);
        set_attributes(&tmp, FILE_FLAGS_AND_ATTRIBUTES(normal_or(attrs))).map_err(|e| io_error(e, "unhide", &tmp))?;
        Ok(publish(&tmp, dest, policy, names, from)?.map(|to| (to, stats)))
    })();
    if !matches!(result, Ok(Ok(_))) {
        discard(&tmp);
    }
    result
}

/// Copies everything in `src` into the existing folder `dst` (an explicit stack, no recursion).
/// Where small files are copied at once, that is done last, when all folders are there.
fn copy_tree(t: &Transfer, src: &Path, dst: &Path) -> Result<TreeStats, Stop> {
    let parallel = t.parallel.map(|p| (p, (p.at_once)(src, dst))).filter(|(_, n)| *n > 1);
    let mut files = Vec::new();
    let mut stats = TreeStats { files: 0, bytes: 0, links: 0 };
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((from_dir, to_dir)) = stack.pop() {
        let v = verbatim(&from_dir).map_err(|e| io_error(e, "read", &from_dir))?;
        for entry in fs::read_dir(&v).map_err(|e| io_error(e, "read", &from_dir))? {
            if t.job.cancelled() {
                return Err(Stop::Cancelled);
            }
            let entry = entry.map_err(|e| io_error(e, "read", &from_dir))?;
            let (from, to) = (from_dir.join(entry.file_name()), to_dir.join(entry.file_name()));
            let meta = fs::symlink_metadata(verbatim(&from).map_err(|e| io_error(e, "read", &from))?)
                .map_err(|e| io_error(e, "read", &from))?;
            if meta.file_type().is_symlink() {
                eprintln!("lumen: not copying the link {}", from.display());
                stats.links += 1;
            } else if meta.is_dir() {
                let v = verbatim(&to).map_err(|e| io_error(e, "create", &to))?;
                fs::create_dir(&v).map_err(|e| io_error(e, "create", &to))?;
                let attrs = meta.file_attributes() & COPIED & !FILE_ATTRIBUTE_READONLY.0;
                if attrs != 0 {
                    set_attributes(&to, FILE_FLAGS_AND_ATTRIBUTES(attrs)).map_err(|e| io_error(e, "copy", &from))?;
                }
                stack.push((from, to));
            } else if parallel.is_some() && meta.len() <= ahead::UP_TO {
                files.push((from, to));
            } else {
                t.job.current(&from);
                match copy_file_flushed(t, &from, &meta, &to)? {
                    Some(n) => {
                        stats.files += 1;
                        stats.bytes += n;
                    }
                    None => return Err(MediaError::Io(format!("{} appeared during the copy", to.display())).into()),
                }
                finish_tree_file(&from, &meta, &to)?;
            }
        }
    }
    if let (Some((p, at_once)), false) = (parallel, files.is_empty()) {
        stats.bytes += ahead::copy_many(p.copy, at_once, &files, t.job)?;
        stats.files += files.len() as u64;
    }
    Ok(stats)
}

/// Why the source folder of a cross-drive move is still there (in full, or in part).
enum NotRemoved {
    /// Nothing of the source was removed.
    Kept(MediaError),
    /// These files (relative to the folder) are gone, the rest of the folder stayed.
    Partly { removed: Vec<PathBuf>, error: MediaError },
}

impl NotRemoved {
    /// The error to report. A partly removed source still has moved files: each one that is gone
    /// from `src` now lives in `copy`, so it is followed (ratings, tags, thumbnails) and, with
    /// `journal`, journaled as its own move (undo takes exactly those back).
    fn follow(self, t: &Transfer, src: &Path, copy: &Path, journal: bool) -> MediaError {
        match self {
            NotRemoved::Kept(e) => e,
            NotRemoved::Partly { removed, error } => {
                for rel in &removed {
                    let (from, to) = (src.join(rel), copy.join(rel));
                    (t.on_moved)(&from, &to);
                    if journal {
                        (t.record)(Op::Moved { from, to });
                    }
                }
                error
            }
        }
    }
}

/// Removes the source folder of a cross-drive move once its copy is in place, for good, but only
/// when it still holds what was copied, nothing was left out, and every file and folder in it can
/// be deleted: one open for DELETE per entry first (and for changing attributes, when it is
/// read-only), so a file another program holds open (a video in a player that does not share
/// deleting) keeps the whole folder instead of half of it. An
/// error names the copy. Should a delete still fail (a file opened after the check), what was
/// removed is reported so the caller can follow it.
fn remove_source_tree(src: &Path, copy: &Path, stats: &TreeStats) -> Result<(), NotRemoved> {
    let kept = |why: String| {
        NotRemoved::Kept(MediaError::Io(format!(
            "copied, but the original folder was kept ({why}); the copy is {}",
            copy.display()
        )))
    };
    if stats.links > 0 {
        return Err(kept(format!("it contains {} links, which are not copied", stats.links)));
    }
    // Every entry below `src`, relative to it: folders in pre-order (parents first).
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    let mut bytes = 0u64;
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = src.join(&rel);
        let entries = verbatim(&dir).and_then(fs::read_dir).map_err(|e| kept(e.to_string()))?;
        for e in entries {
            let e = e.map_err(|e| kept(e.to_string()))?;
            let m = fs::symlink_metadata(e.path()).map_err(|e| kept(e.to_string()))?;
            let child = rel.join(e.file_name());
            if m.is_dir() && !m.file_type().is_symlink() {
                dirs.push((child.clone(), read_only(m.file_attributes())));
                stack.push(child);
            } else {
                bytes += m.len();
                files.push((child, m));
            }
        }
    }
    if (files.len() as u64, bytes) != (stats.files, stats.bytes) {
        return Err(kept("it changed during the copy".into()));
    }
    for (rel, m) in &files {
        open_for_delete(&src.join(rel), false, read_only(m.file_attributes())).map_err(|e| kept(e.to_string()))?;
    }
    let root_attrs = verbatim(src).and_then(fs::symlink_metadata).map_err(|e| kept(e.to_string()))?.file_attributes();
    let root = (PathBuf::new(), read_only(root_attrs));
    for (rel, ro) in dirs.iter().chain(std::iter::once(&root)) {
        open_for_delete(&src.join(rel), true, *ro).map_err(|e| kept(e.to_string()))?;
    }
    let total = files.len();
    let partly = |removed: Vec<PathBuf>, why: String| {
        let error = MediaError::Io(format!(
            "copied to {}, but only {} of {total} files of the original folder could be removed ({why}); the rest is still in {}",
            copy.display(),
            removed.len(),
            src.display()
        ));
        if removed.is_empty() {
            NotRemoved::Kept(error)
        } else {
            NotRemoved::Partly { removed, error }
        }
    };
    let mut removed = Vec::with_capacity(total);
    for (rel, meta) in files {
        let p = src.join(&rel);
        match verbatim(&p).and_then(|v| remove_entry(&v, &meta)) {
            Ok(()) => removed.push(rel),
            Err(e) => return Err(partly(removed, io_error(e, "delete", &p).to_string())),
        }
    }
    // Deepest folders first, the folder itself last.
    for (rel, _) in dirs.iter().rev().chain(std::iter::once(&root)) {
        let d = src.join(rel);
        if let Err(e) = verbatim(&d).and_then(|v| remove_folder(&v)) {
            return Err(partly(removed, io_error(e, "delete", &d).to_string()));
        }
    }
    Ok(())
}

/// Fails unless `src` can be opened for DELETE access, the access a rename needs; another program
/// holding the file open without sharing it gives `InUse`.
fn check_movable(src: &Path) -> Result<(), MediaError> {
    open_for_delete(src, false, false)
}

/// Opens `p` (a folder with `dir`) for DELETE access, and with `read_only` also for changing its
/// attributes (a read-only entry is cleared before it is deleted), then closes it again: fails
/// with `InUse` when another program holds it open without sharing deletes, or has it as its
/// current folder.
fn open_for_delete(p: &Path, dir: bool, read_only: bool) -> Result<(), MediaError> {
    let fail = |e: io::Error| io_error(e, if dir { "delete" } else { "move" }, p);
    let w = wide(&verbatim(p).map_err(fail)?);
    let flags = if dir { FILE_FLAG_BACKUP_SEMANTICS } else { FILE_ATTRIBUTE_NORMAL };
    let access = if read_only { DELETE.0 | FILE_WRITE_ATTRIBUTES.0 } else { DELETE.0 };
    // SAFETY: `w` is a NUL-terminated UTF-16 buffer that outlives the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|e| fail(win32_io_error(e)))?;
    // SAFETY: `handle` came from CreateFileW above and is closed exactly once.
    if let Err(e) = unsafe { CloseHandle(handle) } {
        eprintln!("lumen: CloseHandle failed for {}: {e}", p.display());
    }
    Ok(())
}

/// Adds to `e` that the file a Replace removed is in the Recycle Bin, with nothing in its place.
fn note_replaced(e: MediaError, replaced: &Path) -> MediaError {
    let note = format!("the file it was replacing ({}) is in the Recycle Bin", replaced.display());
    let with = |m: String| format!("{m}; {note}");
    match e {
        MediaError::NotFound(m) => MediaError::NotFound(with(m)),
        MediaError::AccessDenied(m) => MediaError::AccessDenied(with(m)),
        MediaError::Unsupported(m) => MediaError::Unsupported(with(m)),
        MediaError::Decode(m) => MediaError::Decode(with(m)),
        MediaError::Io(m) => MediaError::Io(with(m)),
        MediaError::InUse(m) => MediaError::InUse(with(m)),
        MediaError::OnlineOnly(m) => MediaError::OnlineOnly(with(m)),
        // These carry no text; telling the user matters more than stopping the batch here (the
        // next file runs into the full disk on its own).
        MediaError::DiskFull | MediaError::HeifExtensionMissing | MediaError::RawExtensionMissing => MediaError::Io(with(e.to_string())),
    }
}

/// Renames the finished temp file or folder to `dest`; a name taken meanwhile is a conflict.
fn publish(
    tmp: &Path,
    mut dest: PathBuf,
    policy: ConflictPolicy,
    names: &mut Names,
    from: &dyn Fn() -> String,
) -> Result<Step, MediaError> {
    loop {
        match move_no_replace(tmp, &dest) {
            Ok(()) => return Ok(Ok(dest)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => match taken(policy, names, &dest, from)? {
                Ok(next) => dest = next,
                stopped => return Ok(stopped),
            },
            Err(e) => return Err(io_error(e, "save", &dest)),
        }
    }
}

/// What to do when `dest` turned out to exist at the final rename: keep both tries the next free
/// name; anything else stops (a Replace never replaces a file it did not recycle).
fn taken(policy: ConflictPolicy, names: &mut Names, dest: &Path, from: &dyn Fn() -> String) -> Result<Step, MediaError> {
    Ok(match policy {
        ConflictPolicy::KeepBoth => Ok(names.next_free()?),
        ConflictPolicy::Skip => Err(FileResult::skipped(from())),
        ConflictPolicy::Ask
        | ConflictPolicy::Replace
        | ConflictPolicy::SkipIdentical
        | ConflictPolicy::ReplaceIfNewer
        | ConflictPolicy::ReplaceIfLarger => {
            Err(FileResult::Conflict { from: from(), existing: dest.to_string_lossy().into_owned() })
        }
    })
}

/// The numbered names `<stem> (n).<ext>` after a clashing name (folders: `<name> (n)`).
pub(crate) struct Names {
    dir: PathBuf,
    base: String,
    ext: String,
    n: u32,
}

impl Names {
    pub(crate) fn after(dest: &Path) -> Self {
        let stem = dest.file_stem().unwrap_or_else(|| OsStr::new("file")).to_string_lossy().into_owned();
        let ext = dest.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        Self::with(dest, &stem, ext)
    }

    /// For a folder: the whole name is the stem (a dot in a folder name is not an extension).
    pub(crate) fn whole(dest: &Path) -> Self {
        let name = dest.file_name().unwrap_or_else(|| OsStr::new("folder")).to_string_lossy().into_owned();
        Self::with(dest, &name, String::new())
    }

    fn with(dest: &Path, stem: &str, ext: String) -> Self {
        let (base, n) = split_counter(stem);
        Names { dir: dest.parent().unwrap_or_else(|| Path::new("")).to_path_buf(), base: base.to_string(), ext, n }
    }

    /// The next numbered name that does not exist yet.
    pub(crate) fn next_free(&mut self) -> Result<PathBuf, MediaError> {
        for _ in 0..MAX_NAME_TRIES {
            self.n += 1;
            let p = self.dir.join(numbered(OsStr::new(&self.base), self.n, &self.ext));
            if lookup(&p)?.is_none() {
                return Ok(p);
            }
        }
        Err(MediaError::Io(format!("no free name for {} in {}", self.base, self.dir.display())))
    }
}

/// The metadata of whatever is at `p`, or None if nothing is.
pub(super) fn lookup(p: &Path) -> Result<Option<Metadata>, MediaError> {
    match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(e, "check", p)),
    }
}

/// Case-insensitive identity of a path, as Windows compares names.
pub(super) fn path_key(p: &Path) -> Result<String, MediaError> {
    let v = verbatim(p).map_err(|e| io_error(e, "find", p))?;
    Ok(v.to_string_lossy().trim_end_matches('\\').to_lowercase())
}

/// Whether two paths name the same file on disk.
fn same_file(a: &Path, b: &Path) -> bool {
    match (file_id(a), file_id(b)) {
        (Ok(x), Ok(y)) => x == y,
        (Err(e), _) | (_, Err(e)) => {
            eprintln!(
                "lumen: could not compare {} and {} ({e}); treating them as different files",
                a.display(),
                b.display()
            );
            false
        }
    }
}

/// A plain byte copy standing in for [`copy2`] in tests (it keeps no streams or attributes).
#[cfg(test)]
pub(crate) fn plain_copy(src: &Path, dest: &Path, progress: &dyn Fn(u64) -> bool) -> io::Result<u64> {
    use std::io::Write;
    let bytes = fs::read(verbatim(src)?)?;
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(verbatim(dest)?)?;
    f.write_all(&bytes)?;
    if !progress(bytes.len() as u64) {
        return Err(io::Error::new(ErrorKind::Interrupted, CANCELLED));
    }
    Ok(bytes.len() as u64)
}

/// Transfer seams for tests and other modules' tests: the real copy engine, no journal, no job.
#[cfg(test)]
pub(crate) fn test_transfer<'a>(
    on_moved: &'a dyn Fn(&Path, &Path),
    recycle: &'a dyn Fn(&Path) -> Result<Option<PathBuf>, MediaError>,
    same_volume: &'a dyn Fn(&Path, &Path) -> bool,
    copy_file: &'a CopyFn<'a>,
) -> Transfer<'a> {
    Transfer { on_moved, recycle, same_volume, copy_file, record: &|_| {}, job: &NoJob, parallel: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::time::{Duration, SystemTime};
    use ConflictPolicy::*;

    fn put(dir: &Path, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        fs::write(&p, body).unwrap();
        p
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn no_temps(dir: &Path) {
        let n = names(dir);
        assert!(n.iter().all(|n| !n.ends_with(".lumen-tmp")), "{n:?}");
    }

    /// What the seams saw.
    #[derive(Default)]
    struct Log {
        moved: RefCell<Vec<(PathBuf, PathBuf)>>,
        recycled: RefCell<Vec<PathBuf>>,
        ops: RefCell<Vec<Op>>,
    }

    impl Log {
        fn on_moved(&self) -> impl Fn(&Path, &Path) + '_ {
            |a, b| self.moved.borrow_mut().push((a.to_path_buf(), b.to_path_buf()))
        }
        /// Records and deletes, standing in for the Recycle Bin.
        fn recycle(&self) -> impl Fn(&Path) -> Result<Option<PathBuf>, MediaError> + '_ {
            |p| {
                self.recycled.borrow_mut().push(p.to_path_buf());
                remove_permanently(p)?;
                Ok(None)
            }
        }
        fn record(&self) -> impl Fn(Op) + '_ {
            |op| self.ops.borrow_mut().push(op)
        }
    }

    fn with<R>(log: &Log, same_vol: bool, f: impl FnOnce(&Transfer) -> R) -> R {
        // As on a solid-state disk: several files at once.
        at_once(log, same_vol, &copy2, &NoJob, f)
    }

    /// The seams with four copies at the same time, made by `copy`.
    fn at_once<R>(log: &Log, same_vol: bool, copy: &SharedCopyFn<'_>, job: &dyn JobSink, f: impl FnOnce(&Transfer) -> R) -> R {
        let (on_moved, recycle, record) = (log.on_moved(), log.recycle(), log.record());
        let same = move |_: &Path, _: &Path| same_vol;
        let parallel = Some(Parallel { at_once: &|_, _| 4, copy });
        f(&Transfer { on_moved: &on_moved, recycle: &recycle, same_volume: &same, copy_file: copy, record: &record, job, parallel })
    }

    fn with_copy<R>(log: &Log, same_vol: bool, copy: &CopyFn<'_>, f: impl FnOnce(&Transfer) -> R) -> R {
        let (on_moved, recycle, record) = (log.on_moved(), log.recycle(), log.record());
        let same = move |_: &Path, _: &Path| same_vol;
        f(&Transfer { on_moved: &on_moved, recycle: &recycle, same_volume: &same, copy_file: copy, record: &record, job: &NoJob, parallel: None })
    }

    fn tr<'a>(
        on_moved: &'a dyn Fn(&Path, &Path),
        recycle: &'a dyn Fn(&Path) -> Result<Option<PathBuf>, MediaError>,
        same: &'a dyn Fn(&Path, &Path) -> bool,
        copy: &'a CopyFn<'a>,
    ) -> Transfer<'a> {
        test_transfer(on_moved, recycle, same, copy)
    }

    #[test]
    fn move_same_volume_renames_and_reports() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let files: Vec<PathBuf> = ["a.jpg", "b.png", "c.mp4"].iter().map(|n| put(&src, n, n)).collect();
        let log = Log::default();
        let r = with(&log, true, |t| move_files(t, &files, &dst, Ask)).unwrap();
        let want: Vec<FileResult> = files
            .iter()
            .map(|f| FileResult::Done { from: s(f), to: s(&dst.join(f.file_name().unwrap())) })
            .collect();
        assert_eq!(r, want);
        assert!(files.iter().all(|f| !f.exists()));
        assert_eq!(read(&dst.join("b.png")), "b.png");
        let moved = log.moved.borrow();
        assert_eq!(moved.len(), 3);
        assert_eq!(moved[0], (files[0].clone(), dst.join("a.jpg")));
        assert!(log.recycled.borrow().is_empty());
        assert_eq!(log.ops.borrow()[0], Op::Moved { from: files[0].clone(), to: dst.join("a.jpg") });
    }

    #[test]
    fn rules_for_all_remaining_look_at_both_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let same = put(&src, "same.jpg", "abc");
        let other = put(&src, "other.jpg", "new one");
        put(&dst, "same.jpg", "abc");
        put(&dst, "other.jpg", "old");
        let log = Log::default();
        let r = with(&log, false, |t| copy_files(t, &[same.clone(), other.clone()], &dst, SkipIdentical)).unwrap();
        assert_eq!(r[0], FileResult::skipped(s(&same)));
        assert_eq!(r[1], FileResult::Done { from: s(&other), to: s(&dst.join("other (2).jpg")) });
        assert!(log.recycled.borrow().is_empty());

        // Larger: "new one" (7 bytes) replaces "old" (3); "abc" does not replace "abc".
        let log = Log::default();
        let r = with(&log, false, |t| copy_files(t, &[same.clone(), other.clone()], &dst, ReplaceIfLarger)).unwrap();
        assert_eq!(r[0], FileResult::skipped(s(&same)));
        assert_eq!(r[1], FileResult::Done { from: s(&other), to: s(&dst.join("other.jpg")) });
        assert_eq!(read(&dst.join("other.jpg")), "new one");
        assert_eq!(*log.recycled.borrow(), [dst.join("other.jpg")]);

        // Newer: the existing file is made a day newer, so nothing is replaced.
        let theirs = put(&dst, "same.jpg", "xyz");
        let later = SystemTime::now() + Duration::from_secs(86_400);
        fs::File::options().write(true).open(&theirs).unwrap().set_modified(later).unwrap();
        let log = Log::default();
        let r = with(&log, false, |t| copy_files(t, std::slice::from_ref(&same), &dst, ReplaceIfNewer)).unwrap();
        assert_eq!(r[0], FileResult::skipped(s(&same)));
        assert_eq!(read(&theirs), "xyz");
        let earlier = SystemTime::now() - Duration::from_secs(86_400);
        fs::File::options().write(true).open(&theirs).unwrap().set_modified(earlier).unwrap();
        let r = with(&log, false, |t| copy_files(t, std::slice::from_ref(&same), &dst, ReplaceIfNewer)).unwrap();
        assert_eq!(r[0], FileResult::Done { from: s(&same), to: s(&theirs) });
        assert_eq!(read(&theirs), "abc");
        no_temps(&dst);
    }

    #[test]
    fn ask_reports_conflicts_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let a = put(&src, "a.jpg", "new");
        let b = put(&src, "b.jpg", "b");
        // Windows names are case-insensitive: "A.JPG" clashes with "a.jpg".
        let existing = put(&dst, "A.JPG", "old");
        for same_vol in [true, false] {
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, &[a.clone(), b.clone()], &dst, Ask)).unwrap();
            assert_eq!(r[0], FileResult::Conflict { from: s(&a), existing: s(&dst.join("a.jpg")) });
            assert_eq!(r[1], FileResult::Done { from: s(&b), to: s(&dst.join("b.jpg")) });
            assert_eq!(read(&existing), "old");
            assert_eq!(read(&a), "new");
            assert!(log.recycled.borrow().iter().all(|p| p != &existing));
            fs::rename(dst.join("b.jpg"), &b).unwrap();
            no_temps(&dst);
        }
        let log = Log::default();
        let r = with(&log, false, |t| copy_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
        assert_eq!(r, [FileResult::Conflict { from: s(&a), existing: s(&dst.join("a.jpg")) }]);
        assert_eq!(names(&dst), ["A.JPG"]);
    }

    #[test]
    fn keep_both_skip_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let a = put(&src, "a.jpg", "new");
        put(&dst, "a.jpg", "old");
        put(&dst, "a (2).jpg", "old2");

        let log = Log::default();
        let r = with(&log, true, |t| move_files(t, std::slice::from_ref(&a), &dst, Skip)).unwrap();
        assert_eq!(r, [FileResult::skipped(s(&a))]);
        assert!(a.exists() && log.moved.borrow().is_empty());

        let r = with(&log, true, |t| move_files(t, std::slice::from_ref(&a), &dst, KeepBoth)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&dst.join("a (3).jpg")) }]);
        assert_eq!(read(&dst.join("a (3).jpg")), "new");
        assert_eq!((read(&dst.join("a.jpg")), read(&dst.join("a (2).jpg"))), ("old".into(), "old2".into()));

        // Replace: the existing file goes to the Recycle Bin before anything moves in, and both
        // steps are journaled (undo restores the replaced file after moving this one back).
        let a = put(&src, "a.jpg", "newer");
        let order = RefCell::new(Vec::new());
        let ops = RefCell::new(Vec::new());
        let on_moved = |_: &Path, _: &Path| order.borrow_mut().push("moved");
        let recycle = |p: &Path| {
            assert_eq!(p, dst.join("a.jpg"));
            assert_eq!(read(p), "old", "the existing file is recycled before the move");
            assert!(a.exists());
            order.borrow_mut().push("recycled");
            fs::remove_file(p).map_err(MediaError::from)?;
            Ok(Some(PathBuf::from("bin-item")))
        };
        let record = |op: Op| ops.borrow_mut().push(op);
        let t = Transfer { on_moved: &on_moved, recycle: &recycle, same_volume: &|_, _| true, copy_file: &copy2, record: &record, job: &NoJob, parallel: None };
        let r = move_files(&t, std::slice::from_ref(&a), &dst, Replace).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&dst.join("a.jpg")) }]);
        assert_eq!(*order.borrow(), ["recycled", "moved"]);
        assert_eq!(
            *ops.borrow(),
            [
                Op::Recycled { from: dst.join("a.jpg"), bin: Some("bin-item".into()) },
                Op::Moved { from: a.clone(), to: dst.join("a.jpg") }
            ]
        );
        assert_eq!(read(&dst.join("a.jpg")), "newer");
        assert!(!a.exists());

        // Replace whose recycle fails: that file fails and nothing else happens to it.
        let a = put(&src, "a.jpg", "newest");
        let refuse = |_: &Path| Err(MediaError::AccessDenied("no".into()));
        let t = tr(&|_, _| {}, &refuse, &|_, _| true, &copy2);
        let r = move_files(&t, std::slice::from_ref(&a), &dst, Replace).unwrap();
        assert_eq!(r, [FileResult::Failed { from: s(&a), error: MediaError::AccessDenied("no".into()) }]);
        assert_eq!((read(&a), read(&dst.join("a.jpg"))), ("newest".into(), "newer".into()));

        // Replace on a cross-volume copy: the source stays, the existing copy is recycled.
        let log = Log::default();
        let r = with(&log, false, |t| copy_files(t, std::slice::from_ref(&a), &dst, Replace)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&dst.join("a.jpg")) }]);
        assert_eq!(*log.recycled.borrow(), [dst.join("a.jpg")]);
        assert_eq!((read(&a), read(&dst.join("a.jpg"))), ("newest".into(), "newest".into()));
        no_temps(&dst);
    }

    #[test]
    fn copy_into_same_folder_keeps_both() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        // Same folder written differently (case, trailing separator) is still the same folder.
        let same_dir = PathBuf::from(format!("{}\\", s(tmp.path()).to_uppercase()));
        for policy in [Ask, Skip, Replace, KeepBoth] {
            let log = Log::default();
            let r = with(&log, true, |t| move_files(t, std::slice::from_ref(&a), &same_dir, policy)).unwrap();
            assert_eq!(r, [FileResult::skipped(s(&a))], "{policy:?}");
            assert!(log.moved.borrow().is_empty() && log.recycled.borrow().is_empty());
        }
        let log = Log::default();
        let r = with(&log, true, |t| copy_files(t, std::slice::from_ref(&a), tmp.path(), Ask)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&tmp.path().join("a (2).jpg")) }]);
        let r = with(&log, true, |t| copy_files(t, std::slice::from_ref(&a), tmp.path(), Replace)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&tmp.path().join("a (3).jpg")) }]);
        assert_eq!(names(tmp.path()), ["a (2).jpg", "a (3).jpg", "a.jpg"]);
        // A name without an extension gets no trailing dot.
        let readme = put(tmp.path(), "README", "r");
        let r = with(&log, false, |t| copy_files(t, std::slice::from_ref(&readme), tmp.path(), Ask)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&readme), to: s(&tmp.path().join("README (2)")) }]);
        fs::remove_file(tmp.path().join("README (2)")).unwrap();
        fs::remove_file(readme).unwrap();
        assert_eq!(read(&tmp.path().join("a (2).jpg")), "a");
        assert!(log.moved.borrow().is_empty() && log.recycled.borrow().is_empty());
        assert!(log.ops.borrow().iter().all(|op| matches!(op, Op::Copied { .. })));
    }

    #[test]
    fn locked_file_fails_others_continue() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let a = put(&src, "a.jpg", "a");
        let b = put(&src, "b.jpg", "b");
        let gone = src.join("gone.jpg");
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&a).unwrap();
        for same_vol in [true, false] {
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, &[a.clone(), gone.clone(), b.clone()], &dst, Ask)).unwrap();
            assert!(matches!(&r[0], FileResult::Failed { error: MediaError::InUse(_), .. }), "{r:?}");
            assert!(matches!(&r[1], FileResult::Failed { error: MediaError::NotFound(_), .. }), "{r:?}");
            assert_eq!(r[2], FileResult::Done { from: s(&b), to: s(&dst.join("b.jpg")) });
            fs::rename(dst.join("b.jpg"), &b).unwrap();
            assert_eq!(log.moved.borrow().len(), 1);
            no_temps(&dst);
        }
        let log = Log::default();
        let r = with(&log, true, |t| copy_files(t, &[a.clone(), b.clone()], &dst, Ask)).unwrap();
        assert!(matches!(&r[0], FileResult::Failed { error: MediaError::InUse(_), .. }), "{r:?}");
        assert!(matches!(&r[1], FileResult::Done { .. }), "{r:?}");
        drop(lock);
        assert!(a.exists());
        assert_eq!(names(&dst), ["b.jpg"]);
    }

    #[test]
    fn a_copy_of_an_online_only_file_is_not_marked_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let a = put(&src, "a.jpg", "a");
        let inside = put(&src.join("folder"), "b.jpg", "b");
        for p in [&a, &inside] {
            set_attributes(p, FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_ARCHIVE).unwrap();
        }
        let log = Log::default();
        with(&log, false, |t| copy_files(t, &[a, src.join("folder")], &dst, Ask)).unwrap();
        for copy in ["a.jpg", "folder/b.jpg"] {
            let got = fs::metadata(dst.join(copy)).unwrap().file_attributes();
            assert_eq!(got & (FILE_ATTRIBUTE_OFFLINE.0 | FILE_ATTRIBUTE_ARCHIVE.0), FILE_ATTRIBUTE_ARCHIVE.0, "{copy}");
        }
    }

    #[test]
    fn cross_volume_copy_keeps_streams_attributes_and_time() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let a = put(&src, "a.exe", &"x".repeat(3 << 20));
        // The Mark of the Web: an alternate data stream Explorer and SmartScreen read.
        fs::write(format!("{}:Zone.Identifier", s(&a)), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let old = SystemTime::now() - Duration::from_secs(86_400 * 30);
        fs::File::options().write(true).open(&a).unwrap().set_modified(old).unwrap();
        let mut perms = fs::metadata(&a).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&a, perms).unwrap();

        let log = Log::default();
        let r = with(&log, false, |t| copy_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
        let copy = dst.join("a.exe");
        assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&copy) }]);
        assert!(a.exists() && log.recycled.borrow().is_empty() && log.moved.borrow().is_empty());
        assert_eq!(fs::read(&copy).unwrap(), fs::read(&a).unwrap());
        assert_eq!(read(Path::new(&format!("{}:Zone.Identifier", s(&copy)))), "[ZoneTransfer]\r\nZoneId=3\r\n");
        let meta = fs::metadata(&copy).unwrap();
        assert_eq!(meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN.0, 0, "the copy is not hidden");
        assert!(meta.permissions().readonly(), "read-only stays read-only");
        assert_eq!(meta.modified().unwrap(), fs::metadata(&a).unwrap().modified().unwrap());
        assert_eq!(*log.ops.borrow(), [Op::Copied { created: copy.clone(), bin: None }]);
        no_temps(&dst);
        remove_permanently(tmp.path()).unwrap();
    }

    #[test]
    fn cross_volume_move_deletes_the_source_only_after_a_verified_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let b = put(&src, "b.jpg", "b");
        let old = SystemTime::now() - Duration::from_secs(86_400 * 30);
        fs::File::options().write(true).open(&b).unwrap().set_modified(old).unwrap();
        let log = Log::default();
        let r = with(&log, false, |t| move_files(t, std::slice::from_ref(&b), &dst, Ask)).unwrap();
        let moved_copy = dst.join("b.jpg");
        assert_eq!(r, [FileResult::Done { from: s(&b), to: s(&moved_copy) }]);
        assert!(!b.exists());
        assert!(log.recycled.borrow().is_empty(), "the source is deleted, not recycled, as Explorer does");
        assert_eq!(*log.moved.borrow(), [(b.clone(), moved_copy.clone())]);
        assert_eq!(fs::metadata(&moved_copy).unwrap().modified().unwrap(), old);
        no_temps(&dst);

        // A copy whose content differs: the original stays and the error names the copy.
        let c = put(&src, "c.jpg", "camera");
        let corrupt = |from: &Path, to: &Path, p: &dyn Fn(u64) -> bool| -> io::Result<u64> {
            let n = plain_copy(from, to, p)?;
            fs::write(to, "CAMERA")?;
            Ok(n)
        };
        let log = Log::default();
        let r = with_copy(&log, false, &corrupt, |t| move_files(t, std::slice::from_ref(&c), &dst, Ask)).unwrap();
        match &r[..] {
            [FileResult::Failed { error: MediaError::Io(m), .. }] => {
                assert!(m.contains("could not be removed") && m.contains("differs") && m.contains("c.jpg"), "{m}")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(read(&c), "camera");
        assert!(log.moved.borrow().is_empty() && log.ops.borrow().is_empty());

        // A short copy: also kept.
        let d = put(&src, "d.jpg", "photo");
        let short = |_: &Path, to: &Path, _: &dyn Fn(u64) -> bool| -> io::Result<u64> { fs::write(to, "ph").map(|()| 2) };
        let r = with_copy(&log, false, &short, |t| move_files(t, std::slice::from_ref(&d), &dst, Ask)).unwrap();
        assert!(matches!(&r[..], [FileResult::Failed { error: MediaError::Io(m), .. }] if m.contains("2 bytes")), "{r:?}");
        assert_eq!(read(&d), "photo");
        let err = with_copy(&log, false, &short, |t| move_exact(t, &d, &dst.join("e.jpg"))).unwrap_err();
        assert!(matches!(&err, MediaError::Io(m) if m.contains("could not be removed")), "{err:?}");
        assert_eq!(read(&d), "photo");
    }

    #[test]
    fn cross_volume_move_removes_a_read_only_source() {
        // Cameras mark protected shots read-only; moving them off the card must still work.
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let a = put(&src, "a.jpg", "photo");
        let mut perms = fs::metadata(&a).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&a, perms).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let log = Log::default();
        let r = with(&log, false, |t| move_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
        assert!(matches!(&r[..], [FileResult::Done { .. }]), "{r:?}");
        assert!(!a.exists());
        assert_eq!(read(&dst.join("a.jpg")), "photo");
        assert_eq!(log.moved.borrow().len(), 1);
        // Undo across drives (move_exact) follows the same rule.
        with(&log, false, |t| move_exact(t, &dst.join("a.jpg"), &a)).unwrap();
        assert_eq!(read(&a), "photo");
        assert!(!dst.join("a.jpg").exists());
        no_temps(&src);
        no_temps(&dst);
        remove_permanently(&a).unwrap();
    }

    #[test]
    fn cross_volume_failure_leaves_no_half_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let a = put(&src, "a.jpg", "precious");
        // Half the bytes reach the temp file, then the write fails.
        let broken = |_: &Path, to: &Path, _: &dyn Fn(u64) -> bool| -> io::Result<u64> {
            let mut f = fs::OpenOptions::new().write(true).create_new(true).open(to)?;
            f.write_all(b"prec")?;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        };
        let log = Log::default();
        for kind in ["move", "copy"] {
            let r = with_copy(&log, false, &broken, |t| {
                if kind == "move" { move_files(t, std::slice::from_ref(&a), &dst, Ask) } else { copy_files(t, std::slice::from_ref(&a), &dst, Ask) }
            })
            .unwrap();
            assert!(matches!(&r[..], [FileResult::Failed { error: MediaError::AccessDenied(_), .. }]), "{r:?}");
            assert!(names(&dst).is_empty(), "{:?}", names(&dst));
            assert_eq!(read(&a), "precious");
        }
        assert!(log.recycled.borrow().is_empty() && log.moved.borrow().is_empty());
    }

    #[test]
    fn cancel_stops_the_copy_and_leaves_nothing() {
        struct CancelAfter(Cell<u32>);
        impl JobSink for CancelAfter {
            fn total(&self, _: u64, _: u64) {}
            fn current(&self, _: &Path) {}
            fn file_bytes(&self, _: u64) {}
            fn add_bytes(&self, _: u64) {}
            fn item_done(&self) {}
            fn cancelled(&self) -> bool {
                self.0.set(self.0.get() + 1);
                self.0.get() > 1
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let big = put(&src, "big.mp4", &"v".repeat(8 << 20));
        let after = put(&src, "after.jpg", "x");
        let job = CancelAfter(Cell::new(0));
        let t = Transfer { on_moved: &|_, _| {}, recycle: &|_| Ok(None), same_volume: &|_, _| false, copy_file: &copy2, record: &|_| {}, job: &job, parallel: None };
        let r = copy_files(&t, &[big.clone(), after.clone()], &dst, Ask).unwrap();
        assert_eq!(r, [FileResult::skipped_because(s(&big), CANCELLED), FileResult::skipped_because(s(&after), CANCELLED)]);
        assert!(names(&dst).is_empty(), "{:?}", names(&dst));
        assert!(big.exists() && after.exists());
    }

    #[test]
    fn too_little_space_refuses_the_whole_batch_up_front() {
        let tmp = tempfile::tempdir().unwrap();
        let free = free_space(tmp.path()).expect("free space of the temp drive");
        assert!(free > 0);
        assert_eq!(root_key(Path::new(r"C:\a\b")), Some("c:".into()));
        assert_eq!(root_key(Path::new(r"\\Nas\Photos\x")), Some(r"\\nas\photos".into()));
        assert_eq!(tree_bytes(tmp.path(), &fs::metadata(tmp.path()).unwrap()), 0);
        put(&tmp.path().join("t"), "a", "12345");
        put(&tmp.path().join("t").join("u"), "b", "123");
        let t = tmp.path().join("t");
        assert_eq!(tree_bytes(&t, &fs::metadata(&t).unwrap()), 8);
    }

    #[test]
    fn disk_full_stops_the_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let files: Vec<PathBuf> = ["a.jpg", "b.jpg", "c.jpg"].iter().map(|n| put(&src, n, n)).collect();
        let calls = Cell::new(0);
        let fills = |p: &Path, to: &Path, pr: &dyn Fn(u64) -> bool| -> io::Result<u64> {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                return Err(io::Error::from(io::ErrorKind::StorageFull));
            }
            copy2(p, to, pr)
        };
        let log = Log::default();
        let r = with_copy(&log, false, &fills, |t| move_files(t, &files, &dst, Ask)).unwrap();
        assert_eq!(r[0], FileResult::Done { from: s(&files[0]), to: s(&dst.join("a.jpg")) });
        assert_eq!(r[1], FileResult::Failed { from: s(&files[1]), error: MediaError::DiskFull });
        assert_eq!(r[2], FileResult::Failed { from: s(&files[2]), error: MediaError::DiskFull });
        assert_eq!(calls.get(), 2, "the rest of the batch is not attempted");
        assert!(files[1].exists() && files[2].exists());
        assert_eq!(names(&dst), ["a.jpg"]);
    }

    #[test]
    fn name_taken_during_the_transfer_is_a_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let a = put(&src, "a.jpg", "a");
        let theirs = dst.join("a.jpg");
        // Someone else creates a.jpg after the conflict check, before the final rename.
        let take = || fs::write(&theirs, "theirs").unwrap();
        let racing_rename = |_: &Path, _: &Path| {
            take();
            true
        };
        let racing_copy = |p: &Path, to: &Path, pr: &dyn Fn(u64) -> bool| {
            take();
            copy2(p, to, pr)
        };
        let cross = |_: &Path, _: &Path| false;
        for policy in [Ask, KeepBoth, Skip, Replace] {
            for case in ["same-volume move", "cross-volume move", "copy"] {
                let log = Log::default();
                let (on_moved, recycle) = (log.on_moved(), log.recycle());
                let t = if case == "same-volume move" {
                    tr(&on_moved, &recycle, &racing_rename, &copy2)
                } else {
                    tr(&on_moved, &recycle, &cross, &racing_copy)
                };
                let run = if case == "copy" { copy_files } else { move_files };
                let r = run(&t, std::slice::from_ref(&a), &dst, policy).unwrap();
                let want = match policy {
                    Ask | Replace | SkipIdentical | ReplaceIfNewer | ReplaceIfLarger => {
                        FileResult::Conflict { from: s(&a), existing: s(&theirs) }
                    }
                    Skip => FileResult::skipped(s(&a)),
                    KeepBoth => FileResult::Done { from: s(&a), to: s(&dst.join("a (2).jpg")) },
                };
                assert_eq!(r, [want], "{case} {policy:?}");
                assert_eq!(read(&theirs), "theirs");
                assert!(log.recycled.borrow().iter().all(|p| p != &theirs), "{case} {policy:?}");
                if policy == KeepBoth {
                    assert_eq!(read(&dst.join("a (2).jpg")), "a");
                    if case == "copy" {
                        fs::remove_file(dst.join("a (2).jpg")).unwrap();
                    } else {
                        fs::rename(dst.join("a (2).jpg"), &a).unwrap();
                    }
                }
                assert_eq!(read(&a), "a", "{case} {policy:?}");
                fs::remove_file(&theirs).unwrap();
                assert!(names(&dst).is_empty(), "{case} {policy:?}: {:?}", names(&dst));
            }
        }
    }

    #[test]
    fn long_paths_move_and_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let mut src = tmp.path().to_path_buf();
        let mut dst = tmp.path().join("dst");
        while src.as_os_str().len() < 300 {
            src.push("a-rather-long-folder-name-æøå");
            dst.push("another-long-folder-name-æøå");
        }
        fs::create_dir_all(&dst).unwrap();
        let a = put(&src, "a.jpg", "a");
        let b = put(&src, "b.jpg", "b");
        assert!(dst.join("a.jpg").as_os_str().len() > 260);
        for same_vol in [true, false] {
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
            assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&dst.join("a.jpg")) }]);
            let r = with(&log, same_vol, |t| copy_files(t, std::slice::from_ref(&b), &dst, KeepBoth)).unwrap();
            let to = if same_vol { "b.jpg" } else { "b (2).jpg" };
            assert_eq!(r, [FileResult::Done { from: s(&b), to: s(&dst.join(to)) }]);
            let r = with(&log, same_vol, |t| move_files(t, &[dst.join("a.jpg")], &src, Ask)).unwrap();
            assert_eq!(r, [FileResult::Done { from: s(&dst.join("a.jpg")), to: s(&a) }]);
        }
        assert_eq!(names(&dst), ["b (2).jpg", "b.jpg"]);
        assert!(a.exists() && b.exists());
        assert!(validate_target_dir(&dst).is_ok());
    }

    #[test]
    fn invalid_target_fails_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(&tmp.path().join("src"), "a.jpg", "a");
        let plain = put(tmp.path(), "plain.txt", "x");
        let bin = tmp.path().join("$RECYCLE.BIN").join("S-1-5-21");
        fs::create_dir_all(&bin).unwrap();
        let missing = tmp.path().join("missing");
        for (dir, ok) in [(&missing, false), (&plain, false), (&bin, false), (&tmp.path().to_path_buf(), true)] {
            assert_eq!(validate_target_dir(dir).is_ok(), ok, "{}", dir.display());
        }
        assert!(matches!(validate_target_dir(&missing), Err(MediaError::NotFound(_))));
        for dir in [&missing, &plain, &bin] {
            let log = Log::default();
            assert!(with(&log, true, |t| move_files(t, std::slice::from_ref(&a), dir, Replace)).is_err());
            assert!(with(&log, false, |t| copy_files(t, std::slice::from_ref(&a), dir, Replace)).is_err());
            assert!(log.moved.borrow().is_empty() && log.recycled.borrow().is_empty());
        }
        assert_eq!(read(&a), "a");
        assert!(!missing.exists());
        assert!(names(&bin).is_empty());
        assert_eq!(validate_target_dir(tmp.path()).unwrap(), tmp.path());
        assert_eq!(names(tmp.path()), ["$RECYCLE.BIN", "plain.txt", "src"], "the write check leaves nothing behind");
    }

    fn album(root: &Path) -> PathBuf {
        let a = root.join("Ferie 2024.06");
        put(&a, "a.jpg", "a");
        put(&a.join("inner"), "b.jpg", "b");
        fs::create_dir_all(a.join("empty")).unwrap();
        a
    }

    #[test]
    fn folders_move_and_copy_on_one_and_across_volumes() {
        for same_vol in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
            fs::create_dir_all(&dst).unwrap();
            let a = album(&src);
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
            let to = dst.join("Ferie 2024.06");
            assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&to) }], "same_vol={same_vol}");
            assert!(!a.exists());
            assert_eq!(names(&to), ["a.jpg", "empty", "inner"]);
            assert_eq!(read(&to.join("inner").join("b.jpg")), "b");
            assert_eq!(fs::metadata(&to).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0, 0);
            assert_eq!(*log.moved.borrow(), [(a.clone(), to.clone())]);
            assert_eq!(*log.ops.borrow(), [Op::Moved { from: a.clone(), to: to.clone() }]);
            no_temps(&dst);

            // A copy next to the original keeps both: "Ferie 2024.06 (2)" (no extension split).
            let log = Log::default();
            let r = with(&log, same_vol, |t| copy_files(t, std::slice::from_ref(&to), &dst, Ask)).unwrap();
            let copy = dst.join("Ferie 2024.06 (2)");
            assert_eq!(r, [FileResult::Done { from: s(&to), to: s(&copy) }]);
            assert_eq!(read(&copy.join("inner").join("b.jpg")), "b");
            assert!(copy.join("empty").is_dir());
            assert_eq!(*log.ops.borrow(), [Op::Copied { created: copy.clone(), bin: None }]);

            // Undo of the move puts it back.
            with(&log, same_vol, |t| move_exact(t, &to, &a)).unwrap();
            assert_eq!(read(&a.join("inner").join("b.jpg")), "b");
            assert!(!to.exists());
            no_temps(&dst);
            no_temps(&src);
        }
    }

    #[test]
    fn a_folder_never_goes_into_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let a = album(tmp.path());
        let log = Log::default();
        for kind in ["move", "copy"] {
            let r = with(&log, true, |t| {
                let run = if kind == "move" { move_files } else { copy_files };
                run(t, std::slice::from_ref(&a), &a.join("inner"), Ask)
            })
            .unwrap();
            assert!(matches!(&r[..], [FileResult::Failed { error: MediaError::Unsupported(m), .. }] if m.contains("itself")), "{r:?}");
        }
        assert_eq!(names(&a), ["a.jpg", "empty", "inner"]);
    }

    #[test]
    fn folder_conflicts_ask_keep_both_or_merge() {
        for same_vol in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
            let a = album(&src);
            let existing = dst.join("Ferie 2024.06");
            put(&existing, "a.jpg", "old a");
            put(&existing, "keep.jpg", "keep");
            put(&existing.join("inner"), "c.jpg", "c");

            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
            assert_eq!(r, [FileResult::Conflict { from: s(&a), existing: s(&existing) }]);

            // Replace merges: a.jpg is replaced (recycled), inner gets b.jpg, keep.jpg stays.
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, std::slice::from_ref(&a), &dst, Replace)).unwrap();
            assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&existing) }], "same_vol={same_vol}");
            assert_eq!(names(&existing), ["a.jpg", "empty", "inner", "keep.jpg"]);
            assert_eq!(names(&existing.join("inner")), ["b.jpg", "c.jpg"]);
            assert_eq!(read(&existing.join("a.jpg")), "a");
            assert_eq!(*log.recycled.borrow(), [existing.join("a.jpg")]);
            assert!(!a.exists(), "the merged source folder is removed");
            // Journaled per item, never as one move of the whole folder.
            let ops = log.ops.borrow();
            assert!(ops.iter().all(|op| !matches!(op, Op::Moved { to, .. } if *to == existing)), "{ops:?}");
            assert!(ops.contains(&Op::Moved { from: a.join("inner").join("b.jpg"), to: existing.join("inner").join("b.jpg") }), "{ops:?}");
            drop(ops);

            // Keep both.
            let b = album(&src);
            let log = Log::default();
            let r = with(&log, same_vol, |t| copy_files(t, std::slice::from_ref(&b), &dst, KeepBoth)).unwrap();
            assert_eq!(r, [FileResult::Done { from: s(&b), to: s(&dst.join("Ferie 2024.06 (2)")) }]);
            no_temps(&dst);
        }
    }

    #[test]
    fn a_cross_volume_folder_move_with_a_locked_file_keeps_everything() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir_all(&dst).unwrap();
        let a = album(&src);
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(a.join("inner").join("b.jpg")).unwrap();
        let log = Log::default();
        let r = with(&log, false, |t| move_files(t, std::slice::from_ref(&a), &dst, Ask)).unwrap();
        assert!(matches!(&r[..], [FileResult::Failed { error: MediaError::InUse(_), .. }]), "{r:?}");
        drop(lock);
        assert!(names(&dst).is_empty(), "no half folder: {:?}", names(&dst));
        assert_eq!(names(&a), ["a.jpg", "empty", "inner"]);
        assert!(log.ops.borrow().is_empty());
    }

    #[test]
    fn a_cross_volume_folder_move_with_a_file_open_for_reading_deletes_nothing() {
        // A player that shares reading but not deleting: the copy succeeds, the delete would not.
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir_all(&dst).unwrap();
        let a = album(&src);
        for i in 0..20 {
            put(&a, &format!("z{i:02}.jpg"), "z");
        }
        let open = a.join("inner").join("b.jpg");
        let lock = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&open).unwrap();
        let log = Log::default();
        let items = with(&log, false, |t| transfer_items(t, Kind::Move, std::slice::from_ref(&a), &dst, Ask)).unwrap();
        drop(lock);
        assert!(matches!(&items[0].result, FileResult::Failed { error: MediaError::Io(m), .. } if m.contains("kept")), "{items:?}");
        assert!(items[0].folder && !items[0].partial);
        // Every file of the original is still there, nothing was followed or journaled.
        assert_eq!(names(&a).len(), 23);
        assert_eq!(read(&open), "b");
        assert!(log.moved.borrow().is_empty() && log.ops.borrow().is_empty());
        no_temps(&dst);
    }

    #[test]
    fn a_merge_that_fails_or_is_cancelled_half_way_is_partial_and_journaled() {
        for same_vol in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
            let a = album(&src);
            put(&a, "c.jpg", "c");
            let existing = dst.join("Ferie 2024.06");
            put(&existing, "keep.jpg", "keep");
            // One file nobody may touch: its move fails, the others go in.
            let locked = a.join("c.jpg");
            let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&locked).unwrap();
            let log = Log::default();
            let items = with(&log, same_vol, |t| transfer_items(t, Kind::Move, std::slice::from_ref(&a), &dst, Replace)).unwrap();
            drop(lock);
            assert!(matches!(&items[0].result, FileResult::Failed { .. }), "{items:?}");
            assert!(items[0].partial && items[0].folder, "same_vol={same_vol}");
            assert!(existing.join("a.jpg").exists() && locked.exists());
            let ops = log.ops.borrow();
            assert!(ops.contains(&Op::Moved { from: a.join("a.jpg"), to: existing.join("a.jpg") }), "{ops:?}");
            assert!(log.moved.borrow().iter().any(|(f, _)| *f == a.join("a.jpg")));
        }

        // Cancelled after the first item of the merge: what moved is journaled, the rest stays.
        struct CancelWhen<'a>(&'a Cell<bool>);
        impl JobSink for CancelWhen<'_> {
            fn total(&self, _: u64, _: u64) {}
            fn current(&self, _: &Path) {}
            fn file_bytes(&self, _: u64) {}
            fn add_bytes(&self, _: u64) {}
            fn item_done(&self) {}
            fn cancelled(&self) -> bool {
                self.0.get()
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let a = album(&src);
        let existing = dst.join("Ferie 2024.06");
        put(&existing, "keep.jpg", "keep");
        let stop = Cell::new(false);
        let ops = RefCell::new(Vec::new());
        let on_moved = |_: &Path, _: &Path| stop.set(true);
        let record = |op: Op| ops.borrow_mut().push(op);
        let job = CancelWhen(&stop);
        let t = Transfer { on_moved: &on_moved, recycle: &|_| Ok(None), same_volume: &|_, _| true, copy_file: &copy2, record: &record, job: &job, parallel: None };
        let items = transfer_items(&t, Kind::Move, std::slice::from_ref(&a), &dst, Replace).unwrap();
        assert_eq!(items[0].result, FileResult::skipped_because(s(&a), CANCELLED));
        assert!(items[0].partial);
        assert_eq!(ops.borrow().len(), 1, "{:?}", ops.borrow());
    }

    /// Marks `p` read-only, as Explorer does to every folder it customizes.
    fn mark_read_only(p: &Path) {
        let attrs = fs::symlink_metadata(p).unwrap().file_attributes() & SETTABLE;
        set_attributes(p, FILE_FLAGS_AND_ATTRIBUTES(attrs | FILE_ATTRIBUTE_READONLY.0)).unwrap();
    }

    /// An album whose folders (itself and `inner`) and one file are read-only.
    fn read_only_album(root: &Path) -> PathBuf {
        let a = album(root);
        put(&a, "desktop.ini", "[.ShellClassInfo]\r\nIconResource=x.ico,0\r\n");
        mark_read_only(&a.join("a.jpg"));
        mark_read_only(&a.join("inner"));
        mark_read_only(&a);
        a
    }

    #[test]
    fn a_read_only_folder_is_moved_across_volumes_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir_all(&dst).unwrap();
        let a = read_only_album(&src);
        let log = Log::default();
        let items = with(&log, false, |t| transfer_items(t, Kind::Move, std::slice::from_ref(&a), &dst, Ask)).unwrap();
        let to = dst.join("Ferie 2024.06");
        assert_eq!(items[0].result, FileResult::Done { from: s(&a), to: s(&to) });
        assert!(!items[0].partial, "{items:?}");
        assert!(!a.exists(), "no read-only skeleton is left behind");
        assert_eq!(names(&to), ["a.jpg", "desktop.ini", "empty", "inner"]);
        assert_eq!(read(&to.join("inner").join("b.jpg")), "b");
        assert_eq!(*log.ops.borrow(), [Op::Moved { from: a.clone(), to: to.clone() }]);
        remove_permanently(tmp.path()).unwrap();
    }

    #[test]
    fn read_only_folders_are_deleted_for_good() {
        let tmp = tempfile::tempdir().unwrap();
        let a = read_only_album(tmp.path());
        remove_permanently(&a).unwrap();
        assert!(!a.exists());
    }

    #[test]
    fn a_merged_read_only_source_folder_is_removed() {
        for same_vol in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
            let a = read_only_album(&src);
            let existing = dst.join("Ferie 2024.06");
            put(&existing, "keep.jpg", "keep");
            put(&existing.join("inner"), "c.jpg", "c");
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, std::slice::from_ref(&a), &dst, Replace)).unwrap();
            assert_eq!(r, [FileResult::Done { from: s(&a), to: s(&existing) }], "same_vol={same_vol}");
            assert!(!a.exists(), "same_vol={same_vol}: the merged source folder is removed");
            assert_eq!(names(&existing.join("inner")), ["b.jpg", "c.jpg"]);
            remove_permanently(tmp.path()).unwrap();
        }
    }

    #[test]
    fn a_read_only_folder_that_cannot_go_stays_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let d = put(&tmp.path().join("d"), "x.jpg", "x").parent().unwrap().to_path_buf();
        mark_read_only(&d);
        assert!(remove_folder(&d).is_err(), "it is not empty");
        assert!(read_only(fs::metadata(&d).unwrap().file_attributes()), "marked read-only again");
        remove_permanently(tmp.path()).unwrap();
    }

    #[test]
    fn links_are_skipped_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&dst).unwrap();
        let target = album(&tmp.path().join("real"));
        let link = tmp.path().join("link");
        // A junction needs no privileges (a symbolic link does).
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &s(&link), &s(&target)])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("could not create a junction; skipping");
            return;
        }
        let log = Log::default();
        let r = with(&log, true, |t| copy_files(t, std::slice::from_ref(&link), &dst, Ask)).unwrap();
        assert!(matches!(&r[..], [FileResult::Skipped { reason: Some(_), .. }]), "{r:?}");
        assert!(names(&dst).is_empty());
        fs::remove_dir(&link).unwrap();
        assert!(target.join("a.jpg").exists());
    }

    #[test]
    fn locked_source_never_recycles_what_it_would_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let a = put(&src, "a.jpg", "new");
        let existing = put(&dst, "a.jpg", "old");
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&a).unwrap();
        for same_vol in [true, false] {
            let log = Log::default();
            let r = with(&log, same_vol, |t| move_files(t, std::slice::from_ref(&a), &dst, Replace)).unwrap();
            assert!(matches!(&r[..], [FileResult::Failed { error: MediaError::InUse(_), .. }]), "{r:?}");
            assert!(log.recycled.borrow().is_empty(), "same_vol={same_vol}");
            assert_eq!(read(&existing), "old");
            no_temps(&dst);
        }
        drop(lock);
        assert_eq!(read(&a), "new");
    }

    #[test]
    fn failure_after_recycling_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let a = put(&src, "a.jpg", "new");
        let held = RefCell::new(None::<fs::File>);
        let lock = |p: &Path| *held.borrow_mut() = Some(fs::OpenOptions::new().read(true).share_mode(0).open(p).unwrap());
        let says_so = |r: &[FileResult]| match r {
            [FileResult::Failed { error: MediaError::InUse(m), .. }] => {
                assert!(m.contains("the file it was replacing") && m.contains("is in the Recycle Bin"), "{m}")
            }
            other => panic!("{other:?}"),
        };

        // Same volume: another program opens the source between the check and the rename.
        put(&dst, "a.jpg", "old");
        let recycle = |p: &Path| {
            fs::remove_file(p).unwrap();
            lock(&a);
            Ok(None)
        };
        let t = tr(&|_, _| {}, &recycle, &|_, _| true, &copy2);
        says_so(&move_files(&t, std::slice::from_ref(&a), &dst, Replace).unwrap());
        held.borrow_mut().take();
        assert_eq!(read(&a), "new");

        // Copy path: the final rename of the temp file fails after the existing file was recycled.
        put(&dst, "a.jpg", "old");
        let recycle = |p: &Path| {
            fs::remove_file(p).unwrap();
            let temp = names(&dst).into_iter().find(|n| n.ends_with(".lumen-tmp")).expect("temp file");
            lock(&dst.join(temp));
            Ok(None)
        };
        let t = tr(&|_, _| {}, &recycle, &|_, _| false, &copy2);
        says_so(&copy_files(&t, std::slice::from_ref(&a), &dst, Replace).unwrap());
        held.borrow_mut().take();
        assert_eq!(read(&a), "new");
    }

    #[test]
    fn same_name_twice_in_one_batch_never_replaces_its_own_file() {
        let tmp = tempfile::tempdir().unwrap();
        let x_a = put(&tmp.path().join("A"), "x.jpg", "a");
        let x_b = put(&tmp.path().join("B"), "X.JPG", "b");
        for case in ["same-volume move", "cross-volume move", "copy"] {
            for policy in [Replace, Skip, Ask] {
                let dst = tmp.path().join(format!("dst {case} {policy:?}"));
                let old = put(&dst, "x.jpg", "old");
                let log = Log::default();
                let r = with(&log, case == "same-volume move", |t| {
                    let run = if case == "copy" { copy_files } else { move_files };
                    run(t, &[x_a.clone(), x_b.clone()], &dst, policy)
                })
                .unwrap();
                let first = match policy {
                    Replace => FileResult::Done { from: s(&x_a), to: s(&old) },
                    Skip => FileResult::skipped(s(&x_a)),
                    _ => FileResult::Conflict { from: s(&x_a), existing: s(&old) },
                };
                assert_eq!(r[0], first, "{case} {policy:?}");
                if policy == Replace {
                    // The batch's own file is never replaced (nor silently skipped in its favour).
                    assert_eq!(r[1], FileResult::Conflict { from: s(&x_b), existing: s(&dst.join("X.JPG")) }, "{case}");
                    assert_eq!(read(&old), "a");
                    let recycled = log.recycled.borrow();
                    assert!(recycled.iter().filter(|p| *p == &old).count() == 1, "{case}: {recycled:?}");
                    if case != "copy" {
                        assert_eq!(*log.moved.borrow(), [(x_a.clone(), old.clone())]);
                        fs::rename(&old, &x_a).unwrap();
                    }
                }
                assert_eq!(read(&x_b), "b");
            }
            // Keep both: the second file gets the next free name.
            let dst = tmp.path().join(format!("dst {case} keep"));
            fs::create_dir(&dst).unwrap();
            let log = Log::default();
            let r = with(&log, case == "same-volume move", |t| {
                let run = if case == "copy" { copy_files } else { move_files };
                run(t, &[x_a.clone(), x_b.clone()], &dst, KeepBoth)
            })
            .unwrap();
            assert_eq!(r[0], FileResult::Done { from: s(&x_a), to: s(&dst.join("x.jpg")) }, "{case}");
            assert_eq!(r[1], FileResult::Done { from: s(&x_b), to: s(&dst.join("X (2).JPG")) }, "{case}");
            assert_eq!((read(&dst.join("x.jpg")), read(&dst.join("x (2).jpg"))), ("a".into(), "b".into()));
            if case != "copy" {
                fs::rename(dst.join("x.jpg"), &x_a).unwrap();
                fs::rename(dst.join("x (2).jpg"), &x_b).unwrap();
            }
        }
    }

    #[test]
    fn real_same_volume_check() {
        let tmp = tempfile::tempdir().unwrap();
        let a = put(tmp.path(), "a.jpg", "a");
        assert!(same_volume(&a, tmp.path()));
        assert!(!same_volume(&tmp.path().join("missing.jpg"), tmp.path()));
    }

    #[test]
    fn move_exact_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("a.jpg"), dir.path().join("b.jpg"));
        fs::write(&src, b"src").unwrap();
        fs::write(&dest, b"dest").unwrap();
        for same_vol in [true, false] {
            let log = Log::default();
            assert!(with(&log, same_vol, |t| move_exact(t, &src, &dest)).is_err());
            assert!(log.moved.borrow().is_empty() && log.recycled.borrow().is_empty());
        }
        assert_eq!(fs::read(&dest).unwrap(), b"dest");
        assert_eq!(fs::read(&src).unwrap(), b"src");
        // no temp files left behind
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    /// `n` files `f00.jpg`… in `src`, each with its own name as content.
    fn many(src: &Path, n: usize) -> Vec<PathBuf> {
        (0..n).map(|i| put(src, &format!("f{i:02}.jpg"), &format!("content {i}"))).collect()
    }

    #[test]
    fn several_at_once_keep_order_results_and_journal() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        for kind in [Kind::Copy, Kind::Move] {
            let tmp = tempfile::tempdir().unwrap();
            let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
            fs::create_dir(&dst).unwrap();
            let files = many(&src, 30);
            put(&dst, "f07.jpg", "there before");
            let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| {
                most.fetch_max(running.fetch_add(1, SeqCst) + 1, SeqCst);
                // Until a second copy runs beside the first, however busy the computer is.
                let begun = std::time::Instant::now();
                while most.load(SeqCst) < 2 && begun.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                std::thread::sleep(Duration::from_millis(3));
                let r = copy2(a, b, p);
                running.fetch_sub(1, SeqCst);
                r
            };
            let log = Log::default();
            let r = at_once(&log, false, &copy, &NoJob, |t| transfer_items(t, kind, &files, &dst, Ask)).unwrap();
            assert!((2..=4).contains(&most.load(SeqCst)), "{most:?} at once");
            for (i, item) in r.iter().enumerate() {
                let to = dst.join(files[i].file_name().unwrap());
                if i == 7 {
                    assert_eq!(item.result, FileResult::Conflict { from: s(&files[7]), existing: s(&to) });
                    assert_eq!(read(&to), "there before");
                    assert!(files[7].exists());
                    continue;
                }
                assert_eq!(item.result, FileResult::Done { from: s(&files[i]), to: s(&to) });
                assert_eq!(read(&to), format!("content {i}"));
                assert_eq!(files[i].exists(), kind == Kind::Copy);
                assert_eq!(fs::metadata(&to).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0, 0);
            }
            let journaled: Vec<PathBuf> =
                log.ops.borrow().iter().map(|op| if let Op::Copied { created: p, .. } | Op::Moved { to: p, .. } = op { p.clone() } else { panic!("{op:?}") }).collect();
            let mut in_order = journaled.clone();
            in_order.sort();
            assert_eq!(journaled, in_order);
            assert_eq!(journaled.len(), 29);
            no_temps(&dst);
        }
    }

    #[test]
    fn two_sources_of_one_name_copied_at_once_never_replace_each_other() {
        for policy in [Ask, KeepBoth, Replace, Skip] {
            let tmp = tempfile::tempdir().unwrap();
            let dst = tmp.path().join("dst");
            fs::create_dir(&dst).unwrap();
            let files: Vec<PathBuf> = (0..4).map(|i| put(&tmp.path().join(format!("src{i}")), "a.jpg", &format!("from {i}"))).collect();
            let log = Log::default();
            let r = with(&log, false, |t| copy_files(t, &files, &dst, policy)).unwrap();
            assert_eq!(r[0], FileResult::Done { from: s(&files[0]), to: s(&dst.join("a.jpg")) });
            assert_eq!(read(&dst.join("a.jpg")), "from 0");
            for (i, r) in r.iter().enumerate().skip(1) {
                if policy == KeepBoth {
                    assert_eq!(read(&dst.join(format!("a ({}).jpg", i + 1))), format!("from {i}"));
                } else {
                    assert!(matches!(r, FileResult::Conflict { .. }), "{policy:?}: {r:?}");
                }
            }
            assert!(log.recycled.borrow().is_empty());
            no_temps(&dst);
        }
    }

    #[test]
    fn a_source_changed_after_it_was_copied_ahead_is_copied_again() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let files = many(&src, 5);
        let ahead_of_time = temp_path(&dst, OsStr::new("f04.jpg"), 1);
        let edited = Cell::new(false);
        let on_moved = |_: &Path, _: &Path| {};
        // After the first file is in place, the last (whose copy waits already) is saved again.
        let record = |_: Op| {
            if !edited.replace(true) {
                for _ in 0..500 {
                    if fs::read_to_string(&ahead_of_time).is_ok_and(|b| b == "content 4") {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(ahead_of_time.exists());
                fs::write(&files[4], "edited 4!").unwrap();
            }
        };
        let parallel = Some(Parallel { at_once: &|_, _| 4, copy: &copy2 });
        let t = Transfer { on_moved: &on_moved, recycle: &|_| Ok(None), same_volume: &|_, _| false, copy_file: &copy2, record: &record, job: &NoJob, parallel };
        let r = copy_files(&t, &files, &dst, Ask).unwrap();
        assert!(r.iter().all(|r| matches!(r, FileResult::Done { .. })), "{r:?}");
        assert_eq!(read(&dst.join("f04.jpg")), "edited 4!");
        no_temps(&dst);
    }

    #[test]
    fn a_disk_that_fills_up_ahead_of_time_only_fails_what_does_not_fit() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let full = || io::Error::from_raw_os_error(112);
        // Full only while copies wait beside each other: one at a time everything fits.
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let files = many(&src, 12);
        let calls = AtomicUsize::new(0);
        let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| if calls.fetch_add(1, SeqCst) == 5 { Err(full()) } else { copy2(a, b, p) };
        let r = at_once(&Log::default(), false, &copy, &NoJob, |t| copy_files(t, &files, &dst, Ask)).unwrap();
        assert!(r.iter().all(|r| matches!(r, FileResult::Done { .. })), "{r:?}");
        assert_eq!(names(&dst).len(), 12);

        // Really full from the fourth file on: the rest fail without being tried, none half done.
        let dst = tmp.path().join("dst2");
        fs::create_dir(&dst).unwrap();
        let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| if a.file_name().unwrap() >= OsStr::new("f03.jpg") { Err(full()) } else { copy2(a, b, p) };
        let r = at_once(&Log::default(), false, &copy, &NoJob, |t| copy_files(t, &files, &dst, Ask)).unwrap();
        assert!(r[..3].iter().all(|r| matches!(r, FileResult::Done { .. })), "{r:?}");
        assert!(r[3..].iter().all(|r| matches!(r, FileResult::Failed { error: MediaError::DiskFull, .. })), "{r:?}");
        assert_eq!(names(&dst), ["f00.jpg", "f01.jpg", "f02.jpg"]);
    }

    /// Cancelled once `after` items are done; adds up the bytes of finished files.
    struct CancelAfter {
        after: u64,
        items: Cell<u64>,
        committed: Cell<u64>,
    }

    impl JobSink for CancelAfter {
        fn total(&self, _: u64, _: u64) {}
        fn current(&self, _: &Path) {}
        fn file_bytes(&self, _: u64) {}
        fn add_bytes(&self, b: u64) {
            self.committed.set(self.committed.get() + b);
        }
        fn item_done(&self) {
            self.items.set(self.items.get() + 1);
        }
        fn cancelled(&self) -> bool {
            self.items.get() >= self.after
        }
    }

    #[test]
    fn cancel_leaves_what_is_done_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let files = many(&src, 20);
        let job = CancelAfter { after: 5, items: Cell::new(0), committed: Cell::new(0) };
        let log = Log::default();
        let r = at_once(&log, false, &copy2, &job, |t| move_files(t, &files, &dst, Ask)).unwrap();
        for (i, r) in r.iter().enumerate() {
            match i < 5 {
                true => assert!(matches!(r, FileResult::Done { .. }), "{r:?}"),
                false => assert_eq!(*r, FileResult::skipped_because(s(&files[i]), CANCELLED)),
            }
            assert_eq!(files[i].exists(), i >= 5);
        }
        assert_eq!(names(&dst).len(), 5, "the copies made ahead are gone");
        assert_eq!(log.ops.borrow().len(), 5);
        assert_eq!(job.committed.get(), (0..5).map(|i| format!("content {i}").len() as u64).sum::<u64>());
    }

    #[test]
    fn a_folder_copied_at_once_is_whole_or_not_there() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        for i in 0..5 {
            many(&src.join(format!("sub{i}")).join("deep"), 8);
        }
        fs::create_dir(src.join("empty")).unwrap();
        // One file fails: nothing is left, and the reason is that file's.
        let failed = AtomicBool::new(false);
        let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| {
            if a.ends_with("sub3/deep/f05.jpg") {
                failed.store(true, SeqCst);
                return Err(io::Error::from_raw_os_error(32));
            }
            copy2(a, b, p)
        };
        for kind in [Kind::Copy, Kind::Move] {
            let r = at_once(&Log::default(), false, &copy, &NoJob, |t| transfer_items(t, kind, std::slice::from_ref(&src), &dst, Ask)).unwrap();
            assert!(matches!(&r[0].result, FileResult::Failed { error: MediaError::InUse(m), .. } if m.contains("f05.jpg")), "{r:?}");
            assert!(names(&dst).is_empty());
        }
        assert!(failed.load(SeqCst));
        // A cancelled one leaves nothing either.
        let stop = AtomicBool::new(false);
        struct Flag<'a>(&'a AtomicBool);
        impl JobSink for Flag<'_> {
            fn total(&self, _: u64, _: u64) {}
            fn current(&self, _: &Path) {}
            fn file_bytes(&self, _: u64) {}
            fn add_bytes(&self, _: u64) {}
            fn item_done(&self) {}
            fn cancelled(&self) -> bool {
                self.0.load(SeqCst)
            }
        }
        let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| {
            stop.store(true, SeqCst);
            std::thread::sleep(Duration::from_millis(80));
            copy2(a, b, p)
        };
        let r = at_once(&Log::default(), false, &copy, &Flag(&stop), |t| copy_files(t, std::slice::from_ref(&src), &dst, Ask)).unwrap();
        assert_eq!(r, [FileResult::skipped_because(s(&src), CANCELLED)]);
        assert!(names(&dst).is_empty());
        // And a good one has everything; moved, the original is gone.
        let r = with(&Log::default(), false, |t| move_files(t, std::slice::from_ref(&src), &dst, Ask)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&src), to: s(&dst.join("src")) }]);
        assert!(!src.exists());
        assert!(dst.join("src/empty").is_dir());
        for i in 0..5 {
            for k in 0..8 {
                assert_eq!(read(&dst.join(format!("src/sub{i}/deep/f{k:02}.jpg"))), format!("content {k}"));
            }
        }
    }

    #[test]
    fn large_files_are_copied_one_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir(&dst).unwrap();
        let mut files = many(&src, 6);
        for i in 0..4 {
            let p = src.join(format!("large{i}.bin"));
            fs::write(&p, vec![i as u8; ahead::UP_TO as usize + 1]).unwrap();
            fs::copy(&p, src.join("sub").join(format!("large{i}.bin"))).unwrap();
            files.insert(i * 2, p);
        }
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| {
            let large = a.to_string_lossy().contains("large");
            if large {
                most.fetch_max(running.fetch_add(1, SeqCst) + 1, SeqCst);
                std::thread::sleep(Duration::from_millis(5));
            }
            let r = copy2(a, b, p);
            if large {
                running.fetch_sub(1, SeqCst);
            }
            r
        };
        // Loose, and as a folder (moved: the count and size are checked before the original goes).
        let r = at_once(&Log::default(), false, &copy, &NoJob, |t| copy_files(t, &files, &dst, Ask)).unwrap();
        assert!(r.iter().all(|r| matches!(r, FileResult::Done { .. })), "{r:?}");
        let r = at_once(&Log::default(), false, &copy, &NoJob, |t| move_files(t, std::slice::from_ref(&src), &dst, Ask)).unwrap();
        assert_eq!(r, [FileResult::Done { from: s(&src), to: s(&dst.join("src")) }]);
        assert!(!src.exists());
        assert_eq!(most.load(SeqCst), 1);
        for i in 0..4usize {
            for p in [dst.join(format!("large{i}.bin")), dst.join(format!("src/large{i}.bin")), dst.join(format!("src/sub/large{i}.bin"))] {
                assert!(fs::read(&p).unwrap() == vec![i as u8; ahead::UP_TO as usize + 1], "{}", p.display());
            }
        }
        no_temps(&dst);
    }

    #[test]
    fn a_panicking_copy_is_an_ordinary_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        fs::create_dir(&dst).unwrap();
        let files = many(&src, 6);
        let main = std::thread::current().id();
        let copy = |a: &Path, b: &Path, p: &dyn Fn(u64) -> bool| {
            assert!(std::thread::current().id() == main, "only the workers break");
            copy2(a, b, p)
        };
        let r = at_once(&Log::default(), false, &copy, &NoJob, |t| copy_files(t, &files, &dst, Ask)).unwrap();
        assert!(r.iter().all(|r| matches!(r, FileResult::Done { .. })), "copied when their turn came: {r:?}");
        no_temps(&dst);
    }
}
