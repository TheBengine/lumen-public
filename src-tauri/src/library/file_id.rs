//! Windows file identity: (volume serial, NTFS file index) survives renames and moves on a drive.

use crate::edit::output::{io_error, verbatim, wide, win32_io_error};
use crate::error::MediaError;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

/// `(volume serial number, file index)` of the file or folder at `path`.
pub fn file_id(path: &Path) -> Result<(u64, u64), MediaError> {
    let fail = |e: std::io::Error| io_error(e, "read file identity of", path);
    let p = wide(&verbatim(path).map_err(fail)?);
    // SAFETY: `p` is a NUL-terminated UTF-16 buffer that outlives the call; access 0 only asks for
    // metadata, and backup semantics lets folders be opened too.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(p.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .map_err(|e| fail(win32_io_error(e)))?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `handle` is a valid open handle and `info` a valid out-pointer.
    let got = unsafe { GetFileInformationByHandle(handle, &mut info) };
    // SAFETY: `handle` came from CreateFileW above and is closed exactly once.
    if let Err(e) = unsafe { CloseHandle(handle) } {
        eprintln!("lumen: CloseHandle failed for {}: {e}", path.display());
    }
    got.map_err(|e| fail(win32_io_error(e)))?;
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn id_stable_across_rename() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (dir.path().join("a.jpg"), dir.path().join("b.jpg"), dir.path().join("c.jpg"));
        fs::write(&a, b"x").unwrap();
        fs::write(&c, b"y").unwrap();
        let id = file_id(&a).unwrap();
        fs::rename(&a, &b).unwrap();
        assert_eq!(file_id(&b).unwrap(), id);
        assert_ne!(file_id(&c).unwrap(), id);
        assert!(matches!(file_id(&a), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn id_works_for_long_paths() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = dir.path().to_path_buf();
        while p.as_os_str().len() <= 300 {
            p.push("a_rather_long_folder_name_to_pass_max_path");
        }
        // std::fs handles long paths on Windows by prefixing `\?\` itself.
        fs::create_dir_all(&p).unwrap();
        let f = p.join("img.jpg");
        fs::write(&f, b"x").unwrap();
        assert!(f.as_os_str().len() > 260);
        assert!(file_id(&f).is_ok());
    }
}
