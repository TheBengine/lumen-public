//! Where an edited image is saved and how it gets there: the output subfolder name, a free
//! target name next to the original, and a write that never replaces an existing file.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    MOVEFILE_WRITE_THROUGH,
};

use crate::error::MediaError;

pub(crate) const FORBIDDEN: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
    "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];
/// Publish attempts before giving up; each failed one means the name was taken meanwhile.
const MAX_PUBLISH_TRIES: u32 = 1000;
const MAX_TEMP_TRIES: u32 = 100;
const TEMP_SUFFIX: &str = ".lumen-tmp";
/// A temp file this old is a leftover from a crash, not a write in progress.
pub const STALE_TEMP_AGE: Duration = Duration::from_secs(60 * 60);

/// Whether `name` (with or without an extension) is a Windows device name such as `CON` or `com1.txt`.
pub(crate) fn is_reserved_device(name: &str) -> bool {
    let device = name.split('.').next().unwrap_or(name).trim_end();
    RESERVED.iter().any(|r| r.eq_ignore_ascii_case(device))
}

/// The output subfolder name, trimmed: one path segment of 1–64 characters that Windows accepts.
/// None of `\ / : * ? " < > |` or control characters, not `.`/`..`, no trailing dot or space,
/// not a reserved device name.
pub fn validate_subfolder(name: &str) -> Result<String, MediaError> {
    let n = name.trim();
    let bad = |why: &str| Err(MediaError::Unsupported(format!("output folder name {name:?}: {why}")));
    if !(1..=64).contains(&n.chars().count()) {
        return bad("must be 1-64 characters");
    }
    if n.chars().any(|c| FORBIDDEN.contains(&c) || c.is_control()) {
        return bad(r#"must not contain \ / : * ? " < > | or control characters"#);
    }
    // Covers "." and ".." too. A trailing space cannot survive the trim.
    if n.ends_with('.') {
        return bad("must not end with a dot");
    }
    if is_reserved_device(n) {
        return bad("is a reserved Windows device name");
    }
    Ok(n.to_string())
}

/// The first free name of `<name>.<ext>`, `<name> (2).<ext>`, … in `<source folder>\<subfolder>`.
/// Never `source` itself (compared case-insensitively, as Windows does).
pub fn target_path(source: &Path, subfolder: &str, ext: &str) -> PathBuf {
    let dir = source.parent().unwrap_or_else(|| Path::new("")).join(subfolder);
    let stem = source.file_stem().unwrap_or_else(|| OsStr::new("image"));
    first_free(&dir, stem, ext, source)
}

/// Writes `bytes` to the hidden file `.<name>.lumen-tmp` in `target_dir` (created if needed) and
/// moves it to `final_path` without ever replacing an existing file: if that name was taken
/// meanwhile, the next free `<name> (n).<ext>` is used. Returns the path written. The temp file is
/// removed on any error; one left by a crash is removed by [`sweep_stale_temps`].
pub fn write_atomic(target_dir: &Path, final_path: &Path, bytes: &[u8]) -> Result<PathBuf, MediaError> {
    fs::create_dir_all(target_dir).map_err(|e| io_error(e, "create folder", target_dir))?;
    let (tmp, mut file) = create_temp(target_dir, final_path)?;
    // sync_all: the data is on disk before the name appears, so a crash never leaves a half file.
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written
        .map_err(|e| io_error(e, "write", &tmp))
        // The move keeps attributes: unhide first so the saved copy is a normal file.
        .and_then(|()| set_attributes(&tmp, FILE_ATTRIBUTE_NORMAL).map_err(|e| io_error(e, "unhide", &tmp)))
        .and_then(|()| publish(&tmp, final_path));
    if result.is_err() {
        remove_temp(&tmp);
    }
    result
}

fn first_free(dir: &Path, stem: &OsStr, ext: &str, source: &Path) -> PathBuf {
    let mut n = 1u32;
    loop {
        let p = dir.join(numbered(stem, n, ext));
        if !same_path(&p, source) {
            match fs::symlink_metadata(&p) {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => return p,
                // Unreadable folder: return the name and let the write report the real error.
                Err(_) => return p,
            }
        }
        n += 1;
    }
}

/// `<stem>.<ext>` for n = 1, else `<stem> (n).<ext>`; no dot when `ext` is empty.
pub(crate) fn numbered(stem: &OsStr, n: u32, ext: &str) -> OsString {
    let mut name = stem.to_os_string();
    if n > 1 {
        name.push(format!(" ({n})"));
    }
    if !ext.is_empty() {
        name.push(".");
        name.push(ext);
    }
    name
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

/// Opens a new temp file next to `final_path`. `create_new` so two writers of the same name never
/// share one; a name in use (a concurrent write, or a leftover from a crash) gets a numbered one.
pub(crate) fn create_temp(dir: &Path, final_path: &Path) -> Result<(PathBuf, File), MediaError> {
    let name = final_path.file_name().unwrap_or_else(|| OsStr::new("image"));
    for k in 1..=MAX_TEMP_TRIES {
        let mut tmp_name = OsString::from(".");
        tmp_name.push(name);
        if k > 1 {
            tmp_name.push(format!(".{k}"));
        }
        tmp_name.push(TEMP_SUFFIX);
        let tmp = dir.join(tmp_name);
        match OpenOptions::new().write(true).create_new(true).attributes(FILE_ATTRIBUTE_HIDDEN.0).open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(e, "create", &tmp)),
        }
    }
    Err(MediaError::Io(format!("no free temp file name for {} in {}", name.to_string_lossy(), dir.display())))
}

/// Moves `tmp` to `final_path`, or to the next free numbered name if it is taken.
fn publish(tmp: &Path, final_path: &Path) -> Result<PathBuf, MediaError> {
    let dir = final_path.parent().unwrap_or_else(|| Path::new(""));
    let stem = final_path.file_stem().unwrap_or_else(|| OsStr::new("image")).to_string_lossy().into_owned();
    let ext = final_path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let (base, n) = split_counter(&stem);
    let mut target = final_path.to_path_buf();
    for i in 1..=MAX_PUBLISH_TRIES {
        match move_no_replace(tmp, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                target = dir.join(numbered(OsStr::new(base), n + i, &ext));
            }
            Err(e) => return Err(io_error(e, "save", &target)),
        }
    }
    Err(MediaError::Io(format!("no free output name for {}", final_path.display())))
}

/// `"a (3)"` → `("a", 3)`; `"a"` → `("a", 1)`.
pub(crate) fn split_counter(stem: &str) -> (&str, u32) {
    let parsed = stem.strip_suffix(')').and_then(|s| {
        let i = s.rfind(" (")?;
        let n = s[i + 2..].parse::<u32>().ok().filter(|n| *n >= 2)?;
        Some((&stem[..i], n))
    });
    parsed.unwrap_or((stem, 1))
}

/// Renames `from` to `to`, failing with `AlreadyExists` if `to` exists. `std::fs::rename` replaces
/// an existing target on Windows. `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` has the file
/// system check and rename in one operation, so no other writer can slip in between, and unlike
/// a hard link it also works on FAT32/exFAT cards and sticks.
pub(crate) fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (wide(&verbatim(from)?), wide(&verbatim(to)?));
    // SAFETY: both pointers are NUL-terminated UTF-16 buffers that outlive the call.
    unsafe { MoveFileExW(PCWSTR(f.as_ptr()), PCWSTR(t.as_ptr()), MOVEFILE_WRITE_THROUGH) }.map_err(win32_io_error)
}

/// `\\?\` form of the absolute path, so paths beyond MAX_PATH work as they do with `std::fs`.
pub(crate) fn verbatim(p: &Path) -> io::Result<PathBuf> {
    let abs = std::path::absolute(p)?;
    let s = abs.as_os_str().to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        return Ok(abs);
    }
    let mut out = OsString::new();
    match s.strip_prefix(r"\\") {
        Some(unc) => {
            out.push(r"\\?\UNC\");
            out.push(unc);
        }
        None => {
            out.push(r"\\?\");
            out.push(abs.as_os_str());
        }
    }
    Ok(PathBuf::from(out))
}

pub(crate) fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

pub(crate) fn set_attributes(path: &Path, attributes: FILE_FLAGS_AND_ATTRIBUTES) -> io::Result<()> {
    let p = wide(&verbatim(path)?);
    // SAFETY: a NUL-terminated UTF-16 buffer that outlives the call.
    unsafe { SetFileAttributesW(PCWSTR(p.as_ptr()), attributes) }.map_err(win32_io_error)
}

/// HRESULT_FROM_WIN32(code) is 0x8007_xxxx; std maps the Win32 code to an ErrorKind
/// (ERROR_ALREADY_EXISTS / ERROR_FILE_EXISTS -> AlreadyExists, ERROR_DISK_FULL -> StorageFull).
pub(crate) fn win32_io_error(e: windows::core::Error) -> io::Error {
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((hr & 0xFFFF) as i32)
    } else {
        io::Error::other(e)
    }
}

/// Removes `.*.lumen-tmp` files in `dir` last written more than `max_age` ago (left by a crash
/// mid-save) and returns them. A missing folder has nothing to sweep; other failures are logged.
pub fn sweep_stale_temps(dir: &Path, max_age: Duration) -> Vec<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("lumen: could not look for leftover temp files in {}: {e}", dir.display());
            return Vec::new();
        }
    };
    let now = SystemTime::now();
    let mut removed = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                eprintln!("lumen: could not list {}: {e}", dir.display());
                continue;
            }
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with('.') && name.ends_with(TEMP_SUFFIX) && name.len() > 1 + TEMP_SUFFIX.len()) {
            continue;
        }
        let path = entry.path();
        let old = match entry.metadata().and_then(|m| Ok((m.is_file(), m.modified()?))) {
            Ok((true, modified)) => now.duration_since(modified).is_ok_and(|age| age > max_age),
            Ok((false, _)) => false,
            Err(e) => {
                eprintln!("lumen: could not read {}: {e}", path.display());
                false
            }
        };
        if !old {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                eprintln!("lumen: removed leftover temp file {}", path.display());
                removed.push(path);
            }
            Err(e) => eprintln!("lumen: could not remove leftover temp file {}: {e}", path.display()),
        }
    }
    removed
}

pub(crate) fn remove_temp(tmp: &Path) {
    if let Err(e) = fs::remove_file(tmp) {
        eprintln!("lumen: could not remove temp file {}: {e}", tmp.display());
    }
}

/// An I/O error with what was being done and to which path.
pub(crate) fn io_error(e: io::Error, what: &str, path: &Path) -> MediaError {
    let msg = format!("{what} {}: {e}", path.display());
    if crate::error::is_in_use(&e) {
        return MediaError::InUse(msg);
    }
    match e.kind() {
        ErrorKind::StorageFull => {
            // DiskFull carries no text; keep the path in the log.
            eprintln!("lumen: {msg}");
            MediaError::DiskFull
        }
        ErrorKind::NotFound => MediaError::NotFound(msg),
        ErrorKind::PermissionDenied => MediaError::AccessDenied(msg),
        _ => MediaError::Io(msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn subfolder_validation() {
        assert_eq!(validate_subfolder("Redigeret").unwrap(), "Redigeret");
        assert_eq!(validate_subfolder("  Ferie æøå #2 ").unwrap(), "Ferie æøå #2");
        assert_eq!(validate_subfolder(&"x".repeat(64)).unwrap().len(), 64);
        for bad in ["", "   ", "a\\b", "a/b", "..", ".", "x:", "a.", "a*", "a?", "a\"b", "a<b", "a>b", "a|b", "a\tb", "CON", "lpt1"] {
            assert!(
                matches!(validate_subfolder(bad), Err(MediaError::Unsupported(_))),
                "{bad:?} accepted"
            );
        }
        assert!(validate_subfolder(&"x".repeat(65)).is_err());
    }

    #[test]
    fn unique_target_names() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.jpg");
        fs::write(&source, b"src").unwrap();
        let sub = dir.path().join("Redigeret");
        assert_eq!(target_path(&source, "Redigeret", "jpg"), sub.join("a.jpg"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("a.jpg"), b"1").unwrap();
        fs::write(sub.join("A (2).JPG"), b"2").unwrap();
        assert_eq!(target_path(&source, "Redigeret", "jpg"), sub.join("a (3).jpg"));
        // A different extension is a different name.
        assert_eq!(target_path(&source, "Redigeret", "png"), sub.join("a.png"));
    }

    #[test]
    fn source_path_is_never_a_target() {
        let dir = tempfile::tempdir().unwrap();
        // The source need not exist on disk for the comparison to hold; it is case-insensitive.
        let source = dir.path().join("Photo.JPG");
        let got = first_free(dir.path(), "photo".as_ref(), "jpg", &source);
        assert_eq!(got, dir.path().join("photo (2).jpg"));
    }

    #[test]
    fn write_atomic_never_replaces_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("Ferie #2 æøå 100%").join("Redigeret");
        let first = write_atomic(&sub, &sub.join("x.png"), b"one").unwrap();
        assert_eq!(first, sub.join("x.png"));
        // The final name is taken by the time we publish: the next free name is used.
        let second = write_atomic(&sub, &sub.join("x.png"), b"two").unwrap();
        assert_eq!(second, sub.join("x (2).png"));
        let third = write_atomic(&sub, &sub.join("x (2).png"), b"three").unwrap();
        assert_eq!(third, sub.join("x (3).png"));
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert_eq!(fs::read(&third).unwrap(), b"three");
        let names: Vec<String> =
            fs::read_dir(&sub).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".lumen-tmp")), "{names:?}");
    }

    #[test]
    fn write_atomic_uses_another_temp_name_when_one_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join(".x.png.lumen-tmp");
        fs::write(&stale, b"someone else's").unwrap();
        let out = write_atomic(dir.path(), &dir.path().join("x.png"), b"mine").unwrap();
        assert_eq!(fs::read(out).unwrap(), b"mine");
        assert_eq!(fs::read(&stale).unwrap(), b"someone else's");
    }

    #[test]
    fn temp_file_is_hidden_and_the_saved_copy_is_not() {
        use std::os::windows::fs::MetadataExt;
        let hidden = |p: &Path| fs::metadata(p).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0 != 0;
        let dir = tempfile::tempdir().unwrap();
        let (tmp, file) = create_temp(dir.path(), &dir.path().join("x.png")).unwrap();
        drop(file);
        assert!(hidden(&tmp));
        remove_temp(&tmp);
        let out = write_atomic(dir.path(), &dir.path().join("x.png"), b"1").unwrap();
        assert!(!hidden(&out));
    }

    #[test]
    fn sweep_removes_only_old_lumen_temps() {
        let dir = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - Duration::from_secs(2 * 3600);
        let make = |name: &str, aged: bool| {
            let p = dir.path().join(name);
            let f = File::create(&p).unwrap();
            if aged {
                f.set_modified(old).unwrap();
            }
            p
        };
        let stale = make(".x.png.lumen-tmp", true);
        let stale2 = make(".y.jpg.3.lumen-tmp", true);
        let fresh = make(".z.png.lumen-tmp", false);
        let not_ours = make("x.lumen-tmp", true);
        let other = make(".x.png", true);
        fs::create_dir(dir.path().join(".d.lumen-tmp")).unwrap();
        let mut removed = sweep_stale_temps(dir.path(), STALE_TEMP_AGE);
        removed.sort();
        assert_eq!(removed, vec![stale.clone(), stale2.clone()]);
        assert!(!stale.exists() && !stale2.exists());
        assert!(fresh.exists() && not_ours.exists() && other.exists() && dir.path().join(".d.lumen-tmp").is_dir());
        assert!(sweep_stale_temps(&dir.path().join("missing"), STALE_TEMP_AGE).is_empty());
    }

    #[test]
    fn write_atomic_handles_paths_beyond_max_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut sub = dir.path().to_path_buf();
        while sub.as_os_str().len() < 300 {
            sub.push("a-rather-long-folder-name-æøå");
        }
        let first = write_atomic(&sub, &sub.join("x.jpg"), b"1").unwrap();
        let second = write_atomic(&sub, &sub.join("x.jpg"), b"2").unwrap();
        assert_eq!((first, second.clone()), (sub.join("x.jpg"), sub.join("x (2).jpg")));
        assert_eq!(fs::read(second).unwrap(), b"2");
    }

    #[test]
    fn write_atomic_error_names_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plain");
        fs::write(&file, b"x").unwrap();
        let target_dir = file.join("Redigeret");
        let e = write_atomic(&target_dir, &target_dir.join("x.png"), b"x").unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("Redigeret"), "{msg}");
    }
}
