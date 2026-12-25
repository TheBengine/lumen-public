//! Windows' own dialogs for files: Properties and Open with. Run on the window's thread.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{SHMultiFileProperties, SHObjectProperties, SHOpenWithDialog, OAIF_EXEC, OPENASINFO, SHOP_FILEPATH};

use super::drag_out::data_object;
use crate::error::MediaError;

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// The Properties sheet of one file or folder, or one sheet for several (as Explorer shows it).
/// The sheet stays open on its own; this returns once it is shown.
pub fn show_properties(hwnd: isize, paths: &[PathBuf]) -> Result<(), MediaError> {
    let hwnd = HWND(hwnd as *mut std::ffi::c_void);
    match paths {
        [] => Ok(()),
        [one] => {
            let w = wide(one);
            // SAFETY: a NUL-terminated buffer that outlives the call; no page name.
            let shown = unsafe { SHObjectProperties(Some(hwnd), SHOP_FILEPATH, PCWSTR(w.as_ptr()), PCWSTR::null()) };
            if shown.as_bool() {
                Ok(())
            } else {
                Err(MediaError::Io(format!("Windows could not show the properties of {}", one.display())))
            }
        }
        many => {
            let data = data_object(many, "show the properties")?;
            // SAFETY: a live data object for the files.
            unsafe { SHMultiFileProperties(&data, 0) }
                .map_err(|e| MediaError::Io(format!("Windows could not show the properties: {}", e.message())))
        }
    }
}

/// Windows' "Open with" for `path`; the chosen app opens it.
pub fn open_with(hwnd: isize, path: &Path) -> Result<(), MediaError> {
    let hwnd = HWND(hwnd as *mut std::ffi::c_void);
    let w = wide(path);
    let info = OPENASINFO { pcszFile: PCWSTR(w.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC };
    // SAFETY: `info` and the path buffer outlive the (modal) call.
    match unsafe { SHOpenWithDialog(Some(hwnd), &info) } {
        Ok(()) => Ok(()),
        // Cancel is not an error.
        Err(e) if e.code().0 == 0x800704C7u32 as i32 => Ok(()),
        Err(e) => Err(MediaError::Io(format!("Windows could not open {} with another app: {}", path.display(), e.message()))),
    }
}
