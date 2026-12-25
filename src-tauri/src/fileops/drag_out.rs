//! Dragging files out of Lumen into other programs (Explorer, a chat window, an editor): a normal
//! Windows shell drag with the files as its data. Must run on the window's (OLE) thread.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, ILFree, IShellItemArray, SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHParseDisplayName,
};

use crate::error::MediaError;

/// What the program the files were dropped on did with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DragOutcome {
    /// Dropped nowhere, or the drag was cancelled.
    None,
    Copied,
    /// The target took the files: they are no longer where they were.
    Moved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DragResult {
    pub outcome: DragOutcome,
    /// Ctrl was held when the drag ended ("copy" for a drop on one of Lumen's own folders).
    pub ctrl: bool,
    /// Shift was held when the drag ended ("move", also to another drive).
    pub shift: bool,
}

/// The shell's ids of `paths`, freed on drop.
struct IdLists(Vec<*mut ITEMIDLIST>);

impl Drop for IdLists {
    fn drop(&mut self) {
        for p in &self.0 {
            unsafe { ILFree(Some(*p as *const ITEMIDLIST)) };
        }
    }
}

/// Paths this long (UTF-16 units) are beyond what the shell parses.
const LONG_PATH: usize = 260;

/// The 8.3 short form of a long path (`C:\PHOTOS~1\...`), when the volume keeps short names.
fn short_path(path: &Path) -> Option<PathBuf> {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    let verbatim = crate::edit::output::verbatim(path).ok()?;
    let wide: Vec<u16> = verbatim.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; wide.len() + 1];
    // SAFETY: `wide` is NUL-terminated; `buf` is writable and its length is passed along.
    let n = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let s = OsString::from_wide(&buf[..n]).to_string_lossy().into_owned();
    let plain = s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).or_else(|| s.strip_prefix(r"\\?\").map(str::to_string))?;
    (plain.encode_utf16().count() < LONG_PATH).then(|| PathBuf::from(plain))
}

fn shell_error(e: windows::core::Error, what: &str) -> MediaError {
    MediaError::Io(format!("could not {what}: {}", e.message()))
}

/// The shell's data object for `paths` (what Explorer hands to a drop target or a property sheet).
pub(crate) fn data_object(paths: &[PathBuf], what: &str) -> Result<IDataObject, MediaError> {
    // SAFETY: the id lists are created and freed here; the shell copies them into the array.
    unsafe {
        let mut ids = IdLists(Vec::with_capacity(paths.len()));
        for path in paths {
            let parse = |p: &Path| {
                let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                let mut id: *mut ITEMIDLIST = std::ptr::null_mut();
                SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut id, 0, None).map(|()| id)
            };
            let id = match parse(path) {
                Ok(id) => id,
                // The shell parses at most 259 characters: try the path's 8.3 short form.
                Err(e) => match short_path(path).filter(|_| path.as_os_str().len() >= LONG_PATH) {
                    Some(short) => parse(&short).map_err(|_| shell_error(e, &format!("find {}", path.display())))?,
                    None => return Err(shell_error(e, &format!("find {}", path.display()))),
                },
            };
            ids.0.push(id);
        }
        let consts: Vec<*const ITEMIDLIST> = ids.0.iter().map(|p| *p as *const ITEMIDLIST).collect();
        let items: IShellItemArray = SHCreateShellItemArrayFromIDLists(&consts).map_err(|e| shell_error(e, what))?;
        items.BindToHandler(None, &BHID_DataObject).map_err(|e| shell_error(e, what))
    }
}

/// Runs a shell drag of `paths` from `hwnd` and returns when the user dropped or cancelled.
/// Blocks (with its own message loop), so it must be called on the thread that owns `hwnd`.
pub fn drag_files(hwnd: HWND, paths: &[PathBuf]) -> Result<DragResult, MediaError> {
    if paths.is_empty() {
        return Ok(DragResult { outcome: DragOutcome::None, ctrl: false, shift: false });
    }
    let data = data_object(paths, "prepare the drag")?;
    unsafe {
        let effect: DROPEFFECT = SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY | DROPEFFECT_MOVE)
            .map_err(|e| shell_error(e, "drag the files"))?;
        // Read at once: the key state as it was when the button was released.
        let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
        let shift = GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
        let outcome = if effect == DROPEFFECT_NONE {
            DragOutcome::None
        } else if effect.0 & DROPEFFECT_MOVE.0 != 0 {
            DragOutcome::Moved
        } else {
            DragOutcome::Copied
        };
        Ok(DragResult { outcome, ctrl, shift })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_get_a_short_form_the_shell_can_parse() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dir = tmp.path().to_path_buf();
        for i in 0..6 {
            dir.push(format!("a rather long folder name for drag tests number {i}"));
        }
        let v = crate::edit::output::verbatim(&dir).unwrap();
        std::fs::create_dir_all(&v).unwrap();
        let file = dir.join("photo with a long name.jpg");
        std::fs::write(crate::edit::output::verbatim(&file).unwrap(), b"x").unwrap();
        assert!(file.as_os_str().len() >= LONG_PATH);
        // Volumes without 8.3 names have no short form; with one it is short and real.
        if let Some(short) = short_path(&file) {
            assert!(short.as_os_str().len() < LONG_PATH, "{}", short.display());
            assert!(short.exists());
        }
    }
}
