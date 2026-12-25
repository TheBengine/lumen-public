//! Which files are waiting to be moved: the file list on the Windows clipboard when it carries
//! the move effect (Ctrl+X in Lumen, Explorer or any other program). The clipboard is the truth,
//! so the grid dims exactly what a paste would move, and stops when anything replaces it.
//!
//! A message-only window on its own thread is a clipboard format listener: Windows posts it
//! `WM_CLIPBOARDUPDATE` after every change, by any program. Nothing is polled, and the thread
//! sleeps in `GetMessageW` in between. The page gets `EVENT` only when the cut list differs.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Emitter};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::DataExchange::AddClipboardFormatListener;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE,
};

use super::clipboard;
use crate::commands::lock;
use crate::error::MediaError;

/// Event carrying the paths that are cut now (an empty list when none are).
pub const EVENT: &str = "cut-files";

/// A clipboard another program holds open is asked this many times, this far apart (on top of the
/// 5 x 20 ms inside `clipboard::Open`): most of a second in all.
const READ_ATTEMPTS: u32 = 5;
const READ_RETRY: Duration = Duration::from_millis(100);

/// The cut list last read; `None` until the listener runs (then nothing is shown as cut, since
/// nothing would end it).
static CUT: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// The paths a paste would move: the clipboard's file list when it is a cut, otherwise none.
pub fn cut_paths(clip: Option<(Vec<PathBuf>, bool)>) -> Vec<String> {
    match clip {
        Some((paths, true)) => paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect(),
        _ => Vec::new(),
    }
}

/// Stores `now` as the cut list; true when it differs from the one before (the page is told).
fn replace(state: &Mutex<Option<Vec<String>>>, now: Vec<String>) -> bool {
    let mut cur = lock(state);
    if cur.as_deref() == Some(now.as_slice()) {
        return false;
    }
    *cur = Some(now);
    true
}

/// Reads the clipboard's cut list, waiting out a program that holds the clipboard for a moment.
fn read_cut() -> Result<Vec<String>, MediaError> {
    let mut attempt = 1;
    loop {
        match clipboard::get_files() {
            // Only a busy clipboard is worth another try; a file list that cannot be read stays so.
            Err(MediaError::Io(_)) if attempt < READ_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(READ_RETRY);
            }
            read => return read.map(cut_paths),
        }
    }
}

/// The paths that are cut now (see `EVENT` for changes).
#[tauri::command]
pub fn cut_files() -> Vec<String> {
    lock(&CUT).clone().unwrap_or_default()
}

/// A message-only window that hears every clipboard change.
fn listener_window() -> Result<HWND, MediaError> {
    // SAFETY: a window of the system's STATIC class, owned by the calling thread, never shown.
    // It needs no window procedure of its own: `WM_CLIPBOARDUPDATE` is posted, so the thread's
    // message loop sees it.
    let hwnd = unsafe {
        CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)
    }
    .map_err(|e| clipboard::clip_err("listener window", e))?;
    // SAFETY: `hwnd` was just created by this thread.
    unsafe { AddClipboardFormatListener(hwnd) }.map_err(|e| clipboard::clip_err("listener", e))?;
    Ok(hwnd)
}

/// Runs the calling thread's message loop: `changed` once when the listener is registered (what
/// is on the clipboard already, with no change lost in between), then after every clipboard
/// change. Returns only when the loop ends (the window lives as long as its thread).
fn listen(mut changed: impl FnMut()) -> Result<(), MediaError> {
    let _hwnd = listener_window()?;
    changed();
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid out-pointer; a null window takes every message of this thread.
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        match got.0 {
            0 => return Ok(()),
            -1 => return Err(clipboard::clip_err("listener loop", windows::core::Error::from_thread())),
            _ => {}
        }
        if msg.message == WM_CLIPBOARDUPDATE {
            changed();
        } else {
            // SAFETY: `msg` was filled by GetMessageW above.
            unsafe { DispatchMessageW(&msg) };
        }
    }
}

/// Follows the clipboard on a background thread and sends `EVENT` when the cut list changes.
pub fn watch(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("cut-watch".into()).spawn(move || {
        let outcome = listen(|| {
            let now = read_cut().unwrap_or_else(|e| {
                // Unknown is shown as "nothing cut": a stale dim would promise a move that may not come.
                eprintln!("lumen: could not read the cut files: {e}");
                Vec::new()
            });
            if replace(&CUT, now.clone()) {
                if let Err(e) = app.emit(EVENT, &now) {
                    eprintln!("lumen: could not send the cut files: {e}");
                }
            }
        });
        match outcome {
            Ok(()) => eprintln!("lumen: stopped following the clipboard"),
            Err(e) => eprintln!("lumen: cut files are not shown dimmed ({e})"),
        }
        // Nothing would end a dim now: the page is told that nothing is cut.
        if lock(&CUT).take().is_some_and(|last| !last.is_empty()) {
            if let Err(e) = app.emit(EVENT, Vec::<String>::new()) {
                eprintln!("lumen: could not send the cut files: {e}");
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("lumen: could not start following the clipboard: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn only_a_cut_file_list_counts() {
        assert_eq!(cut_paths(None), Vec::<String>::new());
        assert_eq!(cut_paths(Some((vec![p(r"C:\a\b.jpg")], false))), Vec::<String>::new());
        assert_eq!(
            cut_paths(Some((vec![p(r"C:\a\b.jpg"), p(r"C:\a\Folder")], true))),
            vec![r"C:\a\b.jpg".to_string(), r"C:\a\Folder".to_string()]
        );
        assert_eq!(cut_paths(Some((Vec::new(), true))), Vec::<String>::new());
    }

    #[test]
    fn the_page_is_told_only_about_changes() {
        let state = Mutex::new(None);
        // The first read always counts, also an empty one: the page learns the listener runs.
        assert!(replace(&state, Vec::new()));
        assert!(!replace(&state, Vec::new()));
        assert!(replace(&state, vec!["a".into()]));
        assert!(!replace(&state, vec!["a".into()]));
        assert!(replace(&state, vec!["a".into(), "b".into()]));
        assert!(replace(&state, Vec::new()));
        assert_eq!(*lock(&state), Some(Vec::new()));
    }

    #[test]
    #[ignore = "adds a small private format to the user's clipboard (its contents stay)"]
    fn the_listener_hears_a_clipboard_change() {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = listen(|| tx.send(()).expect("the test is waiting"));
            panic!("the listener loop ended: {r:?}");
        });
        let wait = Duration::from_secs(5);
        rx.recv_timeout(wait).expect("the first call comes once the listener is registered");
        assert!(rx.try_recv().is_err(), "nothing changed yet");
        {
            let name: Vec<u16> = "Lumen.ListenerTest\0".encode_utf16().collect();
            // SAFETY: `name` is NUL-terminated and outlives the call.
            let format = unsafe { windows::Win32::System::DataExchange::RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
            assert_ne!(format, 0);
            let _open = clipboard::Open::acquire().unwrap();
            // Not emptied first: what the user has on the clipboard stays.
            clipboard::put(format, &1u32.to_le_bytes()).unwrap();
        }
        rx.recv_timeout(wait).expect("a clipboard change reaches the listener");
    }
}
