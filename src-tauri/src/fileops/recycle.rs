//! The Windows Recycle Bin: send files and folders there through the shell's `IFileOperation`
//! (no Windows UI, up to [`CHUNK`] items per operation), take them back out for an undo, or
//! delete them for good on drives that have no bin.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use windows::core::{implement, Ref, HRESULT, PCWSTR};
use windows::Win32::Foundation::E_ABORT;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    SHCreateItemFromParsingName, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_NOCONFIRMATION, FOF_NOERRORUI,
    FOF_SILENT, SIGDN_FILESYSPATH,
};

use super::jobs::{JobSink, NoJob};
use crate::edit::output::{io_error, move_no_replace, verbatim};
use crate::error::MediaError;
use crate::wic::ensure_com;

const HR_FILE_NOT_FOUND: i32 = 0x80070002u32 as i32;
const HR_PATH_NOT_FOUND: i32 = 0x80070003u32 as i32;
const HR_ACCESS_DENIED: i32 = 0x80070005u32 as i32;
const HR_FILENAME_EXCED_RANGE: i32 = 0x800700CEu32 as i32;
const HR_SHARING_VIOLATION: i32 = 0x80070020u32 as i32;
/// COPYENGINE_E_SHARING_VIOLATION_SRC: the shell's own "file in use".
const HR_COPYENGINE_SHARING_VIOLATION_SRC: i32 = 0x80270027u32 as i32;

/// Items per shell operation: one operation costs tens of milliseconds, so 2,000 files take a
/// handful of operations instead of 2,000.
const CHUNK: usize = 200;

/// `TSF_DELETE_RECYCLE_IF_POSSIBLE`: set on a delete the shell will send to the Recycle Bin.
const TSF_DELETE_RECYCLE_IF_POSSIBLE: u32 = 0x80;

const VETOED: &str = "the shell would delete this permanently (too large for the Recycle Bin, path too long, or the bin is turned off); not deleted";

/// Whether a delete with these `PreDeleteItem` flags goes to the Recycle Bin (rather than being permanent).
fn will_recycle(flags: u32) -> bool {
    flags & TSF_DELETE_RECYCLE_IF_POSSIBLE != 0
}

/// What happened to one path of [`recycle_many`].
#[derive(Debug, Clone, PartialEq)]
pub enum Recycled {
    /// In the Recycle Bin, at this item when the shell said where.
    Done(Option<PathBuf>),
    Failed(MediaError),
    /// Not tried: the job was cancelled first.
    Cancelled,
}

type R = windows::core::Result<()>;

/// Records each delete's outcome and where the item went, and vetoes any delete the shell would
/// make permanent (for example a file too big for the bin).
#[implement(IFileOperationProgressSink)]
struct Sink {
    state: Arc<SinkState>,
}

#[derive(Default)]
struct SinkState {
    /// Lowercased file-system path → (hrDelete, the item in the Recycle Bin).
    done: Mutex<HashMap<String, (i32, Option<PathBuf>)>>,
    /// The item whose permanent delete was refused (that stops the whole operation).
    vetoed: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The file-system path of a shell item.
fn item_path(item: Option<&IShellItem>) -> Option<PathBuf> {
    let item = item?;
    // SAFETY: GetDisplayName returns a CoTaskMem string that is copied and then freed once.
    unsafe {
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as *const _));
        s.ok().map(PathBuf::from)
    }
}

fn key_of(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches('\\').to_lowercase()
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> R {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> R {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> R {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> R {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> R {
        Ok(())
    }
    fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> R {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> R {
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> R {
        Ok(())
    }
    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> R {
        if will_recycle(flags) {
            return Ok(());
        }
        *lock(&self.state.vetoed) = Some(item_path(item.as_ref()).map(|p| key_of(&p)).unwrap_or_default());
        Err(E_ABORT.into())
    }
    fn PostDeleteItem(&self, _: u32, item: Ref<IShellItem>, hrdelete: HRESULT, created: Ref<IShellItem>) -> R {
        let key = item_path(item.as_ref()).map(|p| key_of(&p)).unwrap_or_default();
        let bin = if hrdelete.is_ok() { item_path(created.as_ref()) } else { None };
        lock(&self.state.done).insert(key, (hrdelete.0, bin));
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> R {
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> R {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> R {
        Ok(())
    }
    fn ResetTimer(&self) -> R {
        Ok(())
    }
    fn PauseTimer(&self) -> R {
        Ok(())
    }
    fn ResumeTimer(&self) -> R {
        Ok(())
    }
}

/// Sends each file to the Recycle Bin, one result per file, in order.
///
/// Never deletes permanently: a file on a drive without a bin fails with `Unsupported`.
pub fn recycle(paths: &[PathBuf]) -> Vec<(PathBuf, Result<(), MediaError>)> {
    paths
        .iter()
        .cloned()
        .zip(recycle_many(paths, &NoJob))
        .map(|(p, r)| match r {
            Recycled::Done(_) => (p, Ok(())),
            Recycled::Failed(e) => (p, Err(e)),
            Recycled::Cancelled => (p, Err(MediaError::Io("cancelled".into()))),
        })
        .collect()
}

/// Deletes each file for good (for drives without a Recycle Bin), one result per file. A folder
/// is deleted with everything in it.
pub fn delete_permanently(paths: &[PathBuf]) -> Vec<(PathBuf, Result<(), MediaError>)> {
    paths.iter().map(|p| (p.clone(), super::transfer::remove_permanently(p))).collect()
}

/// The seam `Transfer` and the editors want: recycle all, stop with the first error.
pub fn recycle_all(paths: &[PathBuf]) -> Result<(), MediaError> {
    recycle(paths).into_iter().try_for_each(|(_, r)| r)
}

/// Whether deleting `path` can go to a Recycle Bin: only fixed drives have one. Removable, network
/// (mapped or UNC), optical and RAM drives do not, and neither does anything unrecognised. A drive
/// mounted in a folder counts as itself, not as the drive the folder is on.
pub fn has_recycle_bin(path: &Path) -> bool {
    let Some(root) = volume_root(path) else { return false };
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated UTF-16 buffer that outlives the call.
    unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) == DRIVE_FIXED }
}

/// The root of the volume `path` is on (`C:\`, `C:\mnt\disk\`, `\\server\share\`).
fn volume_root(path: &Path) -> Option<PathBuf> {
    let abs = std::path::absolute(path).ok()?;
    let plain = strip_verbatim(&abs);
    let wide: Vec<u16> = plain.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; plain.as_os_str().len() + 64];
    // SAFETY: `wide` is NUL-terminated and `buf` is a writable buffer of its stated length.
    unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut buf) }.ok()?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// What one shell operation over a chunk reported.
struct ChunkOutcome {
    done: HashMap<String, (i32, Option<PathBuf>)>,
    vetoed: Option<String>,
    /// Per index in the chunk: the item could not be handed to the shell.
    refused: HashMap<usize, MediaError>,
    run: Option<windows::core::Error>,
}

fn run_chunk(shell_paths: &[PathBuf]) -> Result<ChunkOutcome, MediaError> {
    ensure_com();
    let start = |e: windows::core::Error| map_error(e, "start", Path::new("the Recycle Bin"));
    let state = Arc::new(SinkState::default());
    let mut refused = HashMap::new();
    // SAFETY: plain COM calls on objects created and released in this scope.
    let run = unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(start)?;
        // FOF_NOCONFIRMATION silences the shell's "delete permanently?" prompt, so the sink is what
        // guarantees a delete that cannot be recycled is refused instead.
        op.SetOperationFlags(FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOFX_EARLYFAILURE)
            .map_err(start)?;
        let sink: IFileOperationProgressSink = Sink { state: state.clone() }.into();
        let cookie = op.Advise(&sink).map_err(start)?;
        let mut queued = 0;
        for (i, p) in shell_paths.iter().enumerate() {
            let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let item: windows::core::Result<IShellItem> = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None);
            match item.and_then(|item| op.DeleteItem(&item, None)) {
                Ok(()) => queued += 1,
                Err(e) => {
                    refused.insert(i, map_error(e, "open", p));
                }
            }
        }
        let run = if queued > 0 { op.PerformOperations().err() } else { None };
        if let Err(e) = op.Unadvise(cookie) {
            eprintln!("lumen: could not detach the Recycle Bin progress sink ({e})");
        }
        run
    };
    let done = std::mem::take(&mut *lock(&state.done));
    let vetoed = lock(&state.vetoed).take();
    Ok(ChunkOutcome { done, vetoed, refused, run })
}

/// One path on its way to the bin: its index in the request, the path as given and for the shell.
#[derive(Clone)]
struct Pending {
    index: usize,
    abs: PathBuf,
    shell: PathBuf,
}

/// Sends files and folders to the Recycle Bin, one result per path, in order, with as few shell
/// operations as possible. Never deletes permanently (see [`has_recycle_bin`]). `job` counts each
/// path as one item and can stop the rest between operations.
pub fn recycle_many(paths: &[PathBuf], job: &dyn JobSink) -> Vec<Recycled> {
    let mut out: Vec<Option<Recycled>> = vec![None; paths.len()];
    let mut queue: Vec<Pending> = Vec::new();
    for (index, p) in paths.iter().enumerate() {
        let abs = match std::path::absolute(p) {
            Ok(a) => a,
            Err(e) => {
                out[index] = Some(Recycled::Failed(io_error(e, "find", p)));
                continue;
            }
        };
        if std::fs::symlink_metadata(&abs).is_err() {
            out[index] = Some(Recycled::Failed(MediaError::NotFound(format!("{} does not exist", p.display()))));
        } else if !has_recycle_bin(&abs) {
            out[index] = Some(Recycled::Failed(MediaError::Unsupported("this drive has no Recycle Bin".into())));
        } else {
            // Shell items do not accept the `\\?\` prefix; hand them the plain absolute path.
            let shell = strip_verbatim(&abs);
            queue.push(Pending { index, abs, shell });
        }
    }
    for _ in out.iter().flatten() {
        job.item_done();
    }
    // Paths the shell skipped in a bigger operation (without a veto) go one per operation.
    let mut alone: Vec<Pending> = Vec::new();
    while !queue.is_empty() || !alone.is_empty() {
        if job.cancelled() {
            break;
        }
        let chunk: Vec<Pending> = if alone.is_empty() {
            let n = queue.len().min(CHUNK);
            queue.drain(..n).collect()
        } else {
            vec![alone.remove(0)]
        };
        if let Some(first) = chunk.first() {
            job.current(&first.abs);
        }
        let shells: Vec<PathBuf> = chunk.iter().map(|p| p.shell.clone()).collect();
        let mut outcome = match run_chunk(&shells) {
            Ok(o) => o,
            Err(e) => {
                for p in &chunk {
                    out[p.index] = Some(Recycled::Failed(e.clone()));
                    job.item_done();
                }
                continue;
            }
        };
        let single = chunk.len() == 1;
        let mut again = Vec::new();
        for (k, p) in chunk.into_iter().enumerate() {
            let key = key_of(&p.shell);
            let reported = outcome.done.remove(&key).or_else(|| {
                // One item: whatever the shell reported is about it (its spelling may differ).
                if single && outcome.done.len() == 1 { outcome.done.drain().next().map(|(_, v)| v) } else { None }
            });
            let result = if let Some(e) = outcome.refused.remove(&k) {
                Recycled::Failed(e)
            } else if outcome.vetoed.as_deref() == Some(key.as_str()) || (single && outcome.vetoed.is_some()) {
                Recycled::Failed(MediaError::Unsupported(VETOED.into()))
            } else if let Some((hr, bin)) = reported {
                if hr < 0 {
                    Recycled::Failed(map_error(windows::core::Error::from(HRESULT(hr)), "delete", &p.shell))
                } else if std::fs::symlink_metadata(&p.abs).is_ok() {
                    Recycled::Failed(MediaError::Io(format!(
                        "{} is still there after the Recycle Bin reported success",
                        p.abs.display()
                    )))
                } else {
                    Recycled::Done(bin)
                }
            } else if !single {
                // The operation stopped before this item (a veto, or an early failure).
                again.push(p);
                continue;
            } else if let Some(e) = &outcome.run {
                Recycled::Failed(map_error(e.clone(), "run", &p.shell))
            } else if std::fs::symlink_metadata(&p.abs).is_err() {
                Recycled::Done(None)
            } else {
                Recycled::Failed(MediaError::Io(format!("the Recycle Bin did not take {}", p.shell.display())))
            };
            if let Recycled::Failed(e) = &result {
                eprintln!("lumen: could not recycle {}: {e}", p.abs.display());
            }
            out[p.index] = Some(result);
            job.item_done();
        }
        if outcome.vetoed.is_some() {
            // Each veto settles one item, so this ends: try the rest together again.
            queue.splice(0..0, again);
        } else {
            alone.extend(again);
        }
    }
    out.into_iter().map(|r| r.unwrap_or(Recycled::Cancelled)).collect()
}

/// Takes `bin` (an item in the Recycle Bin, `…\$Recycle.Bin\<user>\$R…`) back out to `to`, never
/// replacing anything, and removes the bin's index entry (`$I…`) so Windows does not list it any
/// more. Folders of `to` that are gone are created again.
pub fn restore_from_bin(bin: &Path, to: &Path) -> Result<(), MediaError> {
    if let Some(parent) = to.parent() {
        let v = verbatim(parent).map_err(|e| io_error(e, "find", parent))?;
        std::fs::create_dir_all(&v).map_err(|e| io_error(e, "create", parent))?;
    }
    move_no_replace(bin, to).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => MediaError::Io(format!("{} already exists", to.display())),
        _ => io_error(e, "restore", to),
    })?;
    let name = bin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(rest) = name.strip_prefix("$R") {
        let info = bin.with_file_name(format!("$I{rest}"));
        if let Err(e) = std::fs::remove_file(&info) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("lumen: restored {} but could not remove its Recycle Bin entry {}: {e}", to.display(), info.display());
            }
        }
    }
    Ok(())
}

/// `\\?\C:\x` becomes `C:\x` and `\\?\UNC\s\x` becomes `\\s\x`; other paths are unchanged.
fn strip_verbatim(path: &Path) -> PathBuf {
    let w: Vec<u16> = path.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    if w.starts_with(&unc) {
        let mut v: Vec<u16> = r"\\".encode_utf16().collect();
        v.extend_from_slice(&w[unc.len()..]);
        return PathBuf::from(OsString::from_wide(&v));
    }
    if w.starts_with(&prefix) && w.get(5) == Some(&(b':' as u16)) {
        return PathBuf::from(OsString::from_wide(&w[4..]));
    }
    path.to_path_buf()
}

fn map_error(e: windows::core::Error, step: &str, path: &Path) -> MediaError {
    let hr = e.code().0;
    let what = format!("Recycle Bin ({step}) {}: HRESULT 0x{:08X}", path.display(), hr as u32);
    match hr {
        // The caller saw the file just before, so a missing *path* means the shell cannot reach it.
        HR_PATH_NOT_FOUND | HR_FILENAME_EXCED_RANGE => {
            MediaError::Unsupported(format!("path too long for the Recycle Bin: {what}"))
        }
        HR_FILE_NOT_FOUND => MediaError::NotFound(what),
        HR_ACCESS_DENIED => MediaError::AccessDenied(what),
        HR_SHARING_VIOLATION | HR_COPYENGINE_SHARING_VIOLATION_SRC => MediaError::InUse(what),
        _ => MediaError::Io(what),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_drive_has_recycle_bin() {
        assert!(has_recycle_bin(&std::env::temp_dir()));
        assert!(volume_root(&std::env::temp_dir()).is_some_and(|r| r.to_string_lossy().ends_with('\\')));
    }

    #[test]
    fn only_recycling_deletes_are_allowed() {
        assert!(will_recycle(0x80));
        assert!(will_recycle(0x80 | 0x4));
        assert!(!will_recycle(0));
        assert!(!will_recycle(0x4));
    }

    #[test]
    fn unc_path_has_no_recycle_bin() {
        assert!(!has_recycle_bin(Path::new(r"\\server\share\a.jpg")));
    }

    #[test]
    fn missing_file_reports_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.jpg");
        let r = recycle(std::slice::from_ref(&missing));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, missing);
        assert!(matches!(r[0].1, Err(MediaError::NotFound(_))), "{:?}", r[0].1);
    }

    #[test]
    fn delete_permanently_removes_files_and_folders_and_reports_missing() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        std::fs::write(&a, b"x").unwrap();
        let sub = dir.path().join("album");
        std::fs::create_dir_all(sub.join("inner")).unwrap();
        std::fs::write(sub.join("inner").join("b.jpg"), b"b").unwrap();
        let r = delete_permanently(&[a.clone(), dir.path().join("b.txt"), sub.clone()]);
        assert!(r[0].1.is_ok());
        assert!(!a.exists());
        assert!(matches!(r[1].1, Err(MediaError::NotFound(_))));
        assert!(r[2].1.is_ok(), "{:?}", r[2].1);
        assert!(!sub.exists());
    }

    /// A file another program holds open (no sharing) must fail and stay on disk.
    #[test]
    fn locked_file_fails_and_stays() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("lumen-recycle-test-locked-{}.txt", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        let held = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap();
        let r = recycle(std::slice::from_ref(&path));
        eprintln!("locked outcome: {:?}", r[0].1);
        assert!(matches!(r[0].1, Err(MediaError::InUse(_))), "{:?}", r[0].1);
        assert!(path.exists(), "failed yet the file is gone");
        drop(held);
    }

    #[test]
    fn strips_only_the_verbatim_prefix() {
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\a\b.jpg")), PathBuf::from(r"C:\a\b.jpg"));
        assert_eq!(strip_verbatim(Path::new(r"C:\a\b.jpg")), PathBuf::from(r"C:\a\b.jpg"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\s\x")), PathBuf::from(r"\\s\x"));
    }

    /// A path over 260 characters is refused with a clear error and the file is left in place.
    #[test]
    fn long_path_is_refused_never_deleted_permanently() {
        let dir = tempfile::tempdir().unwrap();
        let mut long = dir.path().to_path_buf();
        while long.as_os_str().len() < 300 {
            long.push("a_long_folder_name_to_pass_the_limit");
        }
        let ext = |p: &Path| PathBuf::from(format!(r"\\?\{}", p.display()));
        std::fs::create_dir_all(ext(&long)).unwrap();
        let file = long.join(format!("lumen-recycle-test-long-{}.txt", std::process::id()));
        std::fs::write(ext(&file), b"x").unwrap();
        assert!(file.as_os_str().len() > 260);

        // Observed: the shell cannot recycle a path over MAX_PATH and would delete it permanently,
        // so the sink vetoes it. The file must be untouched.
        let r = recycle(std::slice::from_ref(&file));
        assert!(matches!(r[0].1, Err(MediaError::Unsupported(_))), "{:?}", r[0].1);
        assert!(ext(&file).exists(), "refused, yet the file is gone: deleted permanently?");
        // Temp dir removal may not handle long paths; clean up through the extended form.
        let _ = std::fs::remove_dir_all(ext(dir.path()));
    }

    #[test]
    fn a_cancelled_job_tries_nothing() {
        struct Stopped;
        impl JobSink for Stopped {
            fn total(&self, _: u64, _: u64) {}
            fn current(&self, _: &Path) {}
            fn file_bytes(&self, _: u64) {}
            fn add_bytes(&self, _: u64) {}
            fn item_done(&self) {}
            fn cancelled(&self) -> bool {
                true
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(recycle_many(std::slice::from_ref(&a), &Stopped), [Recycled::Cancelled]);
        assert!(a.exists());
    }

    #[test]
    fn restore_puts_the_item_back_and_drops_its_index_entry() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let (r, i) = (bin.join("$RAB12CD.jpg"), bin.join("$IAB12CD.jpg"));
        std::fs::write(&r, b"photo").unwrap();
        std::fs::write(&i, b"index").unwrap();
        let to = dir.path().join("gone").join("a.jpg");
        restore_from_bin(&r, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"photo");
        assert!(!r.exists() && !i.exists());
        // Never over another file.
        std::fs::write(&r, b"again").unwrap();
        assert!(restore_from_bin(&r, &to).is_err());
        assert!(r.exists());
    }

    /// Manual: puts small files and a folder in the user's real Recycle Bin, then takes them back
    /// out the way undo does. `cargo test recycle_and_restore_for_real -- --ignored`
    #[test]
    #[ignore]
    fn recycle_and_restore_for_real() {
        let dir = std::env::temp_dir().join(format!("lumen-recycle-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let files: Vec<PathBuf> = (0..3).map(|i| dir.join(format!("lumen test {i}.txt"))).collect();
        for f in &files {
            std::fs::write(f, b"lumen recycle test").unwrap();
        }
        std::fs::write(dir.join("folder").join("inner.txt"), b"x").unwrap();
        let mut all = files.clone();
        all.push(dir.join("folder"));
        let r = recycle_many(&all, &NoJob);
        eprintln!("{r:?}");
        for (p, out) in all.iter().zip(&r) {
            let Recycled::Done(Some(bin)) = out else { panic!("{out:?}") };
            assert!(!p.exists() && bin.exists(), "{}", bin.display());
            restore_from_bin(bin, p).unwrap();
            assert!(p.exists() && !bin.exists());
        }
        assert!(dir.join("folder").join("inner.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
