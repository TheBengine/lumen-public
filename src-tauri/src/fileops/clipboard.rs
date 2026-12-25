//! Files on the Windows clipboard: `CF_HDROP` plus the `Preferred DropEffect` format, so that
//! Ctrl+C / Ctrl+X in Lumen paste in Explorer (and the reverse).

use std::path::PathBuf;

use crate::error::MediaError;

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

const HEADER_LEN: usize = 20;
const MAX_PATHS: usize = 100_000;
const CF_HDROP: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

pub(crate) fn clip_err(what: &str, e: windows::core::Error) -> MediaError {
    MediaError::Io(format!("clipboard {what}: {e}"))
}

/// Explorer does not accept `\?\` paths on the clipboard.
fn strip_verbatim(p: &std::path::Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// Builds a `DROPFILES` block: 20-byte header (`fWide = 1`) and a double-NUL-terminated UTF-16 list.
/// Verbatim `\?\` prefixes are stripped; Explorer does not accept them.
pub fn encode_dropfiles(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + paths.len() * 64);
    out.extend_from_slice(&(HEADER_LEN as u32).to_le_bytes()); // pFiles
    out.extend_from_slice(&[0u8; 12]); // pt.x, pt.y, fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths {
        for u in strip_verbatim(p).as_os_str().encode_wide() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn ansi_to_wide(bytes: &[u8]) -> Vec<u16> {
    if bytes.is_empty() {
        return Vec::new();
    }
    // SAFETY: both calls only read `bytes` and write into `out`, sized by the first call.
    unsafe {
        let n = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if n <= 0 {
            return Vec::new();
        }
        let mut out = vec![0u16; n as usize];
        let m = MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut out),
        );
        out.truncate(m.max(0) as usize);
        out
    }
}

/// Parses a `DROPFILES` block from any program. Hostile input is bounded: `pFiles` must lie inside
/// the buffer, the list stops at the double NUL or the buffer end, and at most 100 000 paths are read.
/// ANSI lists (`fWide = 0`) are decoded with the system code page.
pub fn decode_dropfiles(bytes: &[u8]) -> Result<Vec<PathBuf>, MediaError> {
    let bad = |m: &str| MediaError::Unsupported(format!("clipboard file list: {m}"));
    if bytes.len() < HEADER_LEN {
        return Err(bad("too short"));
    }
    let p_files = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let wide = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) != 0;
    if p_files < HEADER_LEN || p_files > bytes.len() {
        return Err(bad("bad offset"));
    }
    let data = &bytes[p_files..];
    let mut out = Vec::new();
    if wide {
        let units: Vec<u16> = data
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        for s in units.split(|&u| u == 0) {
            if s.is_empty() || out.len() >= MAX_PATHS {
                break; // double NUL (or the cap)
            }
            out.push(PathBuf::from(OsString::from_wide(s)));
        }
    } else {
        for s in data.split(|&b| b == 0) {
            if s.is_empty() || out.len() >= MAX_PATHS {
                break;
            }
            let w = ansi_to_wide(s);
            if w.is_empty() {
                eprintln!("clipboard: skipping an undecodable ANSI path entry");
                continue;
            }
            out.push(PathBuf::from(OsString::from_wide(&w)));
        }
    }
    Ok(out)
}

/// Closes the clipboard on drop.
pub(crate) struct Open;

impl Open {
    /// Another program may hold the clipboard briefly: retry 5 times, 20 ms apart.
    pub(crate) fn acquire() -> Result<Open, MediaError> {
        for attempt in 0..5 {
            // SAFETY: plain Win32 call; a null owner window is allowed.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Open);
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Err(MediaError::Io(
            "clipboard is in use by another program".into(),
        ))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: we hold the clipboard.
        let _ = unsafe { CloseClipboard() };
    }
}

fn drop_effect_format() -> u32 {
    let name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr())) }
}

/// Hands `data` to the clipboard as format `format`. The system owns the memory on success.
pub(crate) fn put(format: u32, data: &[u8]) -> Result<(), MediaError> {
    // SAFETY: the HGLOBAL is locked only while copying; ownership passes to the system when
    // SetClipboardData succeeds, and is freed here when it fails.
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len()).map_err(|e| clip_err("alloc", e))?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err(MediaError::Io("clipboard: could not lock memory".into()));
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        let _ = GlobalUnlock(h);
        if let Err(e) = SetClipboardData(format, Some(HANDLE(h.0))) {
            let _ = GlobalFree(Some(h));
            return Err(clip_err("set", e));
        }
    }
    Ok(())
}

/// Copies the bytes of clipboard format `format`, if present. The clipboard must be open.
pub(super) fn fetch(format: u32) -> Option<Vec<u8>> {
    // SAFETY: the handle belongs to the clipboard and is only read while locked.
    unsafe {
        let h = GetClipboardData(format).ok()?;
        let g = HGLOBAL(h.0);
        let size = GlobalSize(g);
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }
}

/// Puts `paths` on the clipboard as a file list; `cut` marks it as a move (Ctrl+X), else a copy.
pub fn set_files(paths: &[PathBuf], cut: bool) -> Result<(), MediaError> {
    let list = encode_dropfiles(paths);
    let effect = if cut {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let _open = Open::acquire()?;
    // SAFETY: the clipboard is open.
    unsafe { EmptyClipboard() }.map_err(|e| clip_err("clear", e))?;
    put(CF_HDROP, &list)?;
    if let Err(e) = put(drop_effect_format(), &effect.to_le_bytes()) {
        // Without the effect marker a cut would paste as a copy: leave nothing behind.
        // SAFETY: the clipboard is still open.
        if let Err(e2) = unsafe { EmptyClipboard() } {
            eprintln!("clipboard: could not clear after a failed drop-effect write: {e2}");
        }
        return Err(e);
    }
    Ok(())
}

/// Empties the clipboard (after a cut has been pasted, as Explorer does).
pub fn clear() -> Result<(), MediaError> {
    let _open = Open::acquire()?;
    // SAFETY: the clipboard is open.
    unsafe { EmptyClipboard() }.map_err(|e| clip_err("clear", e))
}

/// The file list on the clipboard and whether it is a cut; `None` when there is no `CF_HDROP`.
pub fn get_files() -> Result<Option<(Vec<PathBuf>, bool)>, MediaError> {
    // SAFETY: plain Win32 query.
    if unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_err() {
        return Ok(None);
    }
    let _open = Open::acquire()?;
    let Some(bytes) = fetch(CF_HDROP) else {
        return Ok(None);
    };
    let paths = decode_dropfiles(&bytes)?;
    let cut = fetch(drop_effect_format())
        .and_then(|b| {
            b.get(0..4)
                .map(|d| u32::from_le_bytes(d.try_into().unwrap()))
        })
        .is_some_and(|e| e & DROPEFFECT_MOVE != 0);
    Ok(Some((paths, cut)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropfiles_roundtrip() {
        let paths = vec![
            PathBuf::from(r"C:\pics\æøå #2 100%.jpg"),
            PathBuf::from(r"D:\x\b.png"),
        ];
        let bytes = encode_dropfiles(&paths);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);
        assert_eq!(decode_dropfiles(&bytes).unwrap(), paths);
    }

    #[test]
    fn encode_strips_verbatim_prefix() {
        let bytes = encode_dropfiles(&[
            PathBuf::from(r"\\?\C:\a\b.jpg"),
            PathBuf::from(r"\\?\UNC\srv\share\c.jpg"),
        ]);
        assert_eq!(
            decode_dropfiles(&bytes).unwrap(),
            vec![
                PathBuf::from(r"C:\a\b.jpg"),
                PathBuf::from(r"\\srv\share\c.jpg")
            ]
        );
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(decode_dropfiles(&[1, 2, 3]).is_err());
        let mut b = encode_dropfiles(&[PathBuf::from(r"C:\a.jpg")]);
        b[0..4].copy_from_slice(&9999u32.to_le_bytes());
        assert!(decode_dropfiles(&b).is_err());
        b[0..4].copy_from_slice(&4u32.to_le_bytes()); // inside the header
        assert!(decode_dropfiles(&b).is_err());
    }

    #[test]
    fn decode_tolerates_missing_terminator_and_ansi() {
        let mut b = encode_dropfiles(&[PathBuf::from(r"C:\a.jpg")]);
        b.truncate(b.len() - 4); // lose the double NUL (and half a char is not an issue: even length)
        let got = decode_dropfiles(&b).unwrap();
        assert_eq!(got.len(), 1);
        let mut a = vec![0u8; 20];
        a[0..4].copy_from_slice(&20u32.to_le_bytes());
        a.extend_from_slice(b"C:\\a.jpg\0D:\\b.png\0\0");
        assert_eq!(
            decode_dropfiles(&a).unwrap(),
            vec![PathBuf::from(r"C:\a.jpg"), PathBuf::from(r"D:\b.png")]
        );
    }

    #[test]
    fn decode_never_yields_empty_paths() {
        let mut a = vec![0u8; 20];
        a[0..4].copy_from_slice(&20u32.to_le_bytes());
        a.extend_from_slice(b"C:\\a\xff\xfe.jpg\0\x81\x8d\0D:\\b.png\0\0");
        let got = decode_dropfiles(&a).unwrap();
        assert!(!got.is_empty());
        assert!(got.iter().all(|p| !p.as_os_str().is_empty()));
        let mut w = encode_dropfiles(&[]);
        w.extend_from_slice(&[0, 0, 0, 0]);
        assert!(decode_dropfiles(&w).unwrap().is_empty());
    }

    #[test]
    #[ignore = "overwrites the user's clipboard"]
    fn clipboard_roundtrip() {
        let a = PathBuf::from(r"C:\lumen-test\a.jpg");
        let b = PathBuf::from(r"C:\lumen-test\b æ.png");
        set_files(&[a.clone(), b.clone()], true).unwrap();
        assert_eq!(
            get_files().unwrap(),
            Some((vec![a.clone(), b.clone()], true))
        );
        set_files(std::slice::from_ref(&a), false).unwrap();
        assert_eq!(get_files().unwrap(), Some((vec![a], false)));
    }
}
