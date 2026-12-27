//! The main window: remembered placement (position, size, maximized), shown only once the page
//! has painted, and the WebView2 settings Lumen needs (no browser accelerator keys).

use crate::commands::{lock, AppState};
use crate::db::Db;
use crate::error::MediaError;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, SetWindowPlacement, ShowWindow, SHOW_WINDOW_CMD, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED,
    SW_SHOWNORMAL, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};

pub const SETTING_PLACEMENT: &str = "window.placement";
/// The window is shown after this even if the page never says it is ready.
pub const SHOW_FALLBACK: Duration = Duration::from_secs(3);
/// Smallest restored size in physical px; anything smaller is treated as damaged.
const MIN_W: i32 = 320;
const MIN_H: i32 = 240;
const MAX_EDGE: i32 = 32_768;

/// Where the window was, in workspace coordinates (as `GetWindowPlacement` reports them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub maximized: bool,
}

impl Placement {
    pub fn is_sane(&self) -> bool {
        let (w, h) = (self.right - self.left, self.bottom - self.top);
        (MIN_W..=MAX_EDGE).contains(&w)
            && (MIN_H..=MAX_EDGE).contains(&h)
            && self.left.abs() <= MAX_EDGE
            && self.top.abs() <= MAX_EDGE
    }

    /// The stored setting, or `None` when it is missing, unreadable or not a usable size.
    pub fn parse(raw: &str) -> Option<Placement> {
        match serde_json::from_str::<Placement>(raw) {
            Ok(p) if p.is_sane() => Some(p),
            Ok(p) => {
                eprintln!("lumen: ignoring an unusable saved window placement {p:?}");
                None
            }
            Err(e) => {
                eprintln!("lumen: ignoring an unreadable saved window placement ({raw}): {e}");
                None
            }
        }
    }

    fn from_win32(wp: &WINDOWPLACEMENT) -> Placement {
        let r = wp.rcNormalPosition;
        let cmd = wp.showCmd as i32;
        // A minimized window remembers whether it comes back maximized.
        let maximized = cmd == SW_SHOWMAXIMIZED.0
            || (cmd == SW_SHOWMINIMIZED.0 && wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0);
        Placement { left: r.left, top: r.top, right: r.right, bottom: r.bottom, maximized }
    }
}

/// Live window state kept by the app.
pub struct WindowMemory {
    /// Last placement seen while the window was not fullscreen.
    last: Mutex<Option<Placement>>,
    /// The window should come up maximized when it is shown.
    show_maximized: AtomicBool,
    shown: AtomicBool,
    /// Signals when the close-time placement write has finished (see `save`, `finish_save`).
    saving: Mutex<Option<Receiver<()>>>,
}

impl WindowMemory {
    pub fn new() -> Self {
        WindowMemory {
            last: Mutex::new(None),
            show_maximized: AtomicBool::new(false),
            shown: AtomicBool::new(false),
            saving: Mutex::new(None),
        }
    }
}

impl Default for WindowMemory {
    fn default() -> Self {
        Self::new()
    }
}

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static SETUP_DONE: OnceLock<Instant> = OnceLock::new();

/// Call first thing in `run()`.
pub fn mark_process_start() {
    let _ = PROCESS_START.set(Instant::now());
}

pub fn mark_setup_done() {
    let _ = SETUP_DONE.set(Instant::now());
}

fn ms_since_start(t: Instant) -> u128 {
    PROCESS_START.get().map(|s| t.duration_since(*s).as_millis()).unwrap_or(0)
}

fn hwnd(window: &WebviewWindow) -> Result<HWND, MediaError> {
    window.hwnd().map_err(|e| MediaError::Io(format!("no window handle: {e}")))
}

/// The window's placement now; `None` in fullscreen (that rectangle is the monitor, not the window)
/// and as the small player.
pub fn capture(window: &WebviewWindow) -> Option<Placement> {
    if crate::mini::is_on() || window.is_fullscreen().unwrap_or(false) {
        return None;
    }
    let h = hwnd(window).ok()?;
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: `wp` is a correctly sized WINDOWPLACEMENT.
    match unsafe { GetWindowPlacement(h, &mut wp) } {
        Ok(()) => Some(Placement::from_win32(&wp)).filter(Placement::is_sane),
        Err(e) => {
            eprintln!("lumen: could not read the window placement: {e}");
            None
        }
    }
}

/// Remembers the current placement in memory (called on move and resize).
pub fn remember(window: &WebviewWindow) {
    if let Some(p) = capture(window) {
        if let Some(mem) = window.try_state::<WindowMemory>() {
            *lock(&mem.last) = Some(p);
        }
    }
}

/// The process waits this long at exit for the placement write (a relink can hold the database).
pub const SAVE_WAIT: Duration = Duration::from_secs(2);

/// Stores the last placement (called on the UI thread when the window is asked to close). The
/// placement is read here; the database write runs on its own thread so a busy database never
/// freezes the window, and `finish_save` lets it end before the process does.
pub fn save(window: &WebviewWindow) {
    remember(window);
    let Some(mem) = window.try_state::<WindowMemory>() else { return };
    let Some(p) = *lock(&mem.last) else { return };
    let app = window.app_handle().clone();
    let done = spawn_signalled("window-save", move || {
        let Some(st) = app.try_state::<AppState>() else { return };
        let saved = save_placement(&lock(&st.db), &p);
        if let Err(e) = saved {
            eprintln!("lumen: could not save the window placement: {e}");
        }
    });
    *lock(&mem.saving) = done;
}

/// Runs `work` on a named thread; the receiver gets a message when it is done (it disconnects
/// if the work panicked). `None` (logged) if the thread could not start.
pub(crate) fn spawn_signalled(name: &str, work: impl FnOnce() + Send + 'static) -> Option<Receiver<()>> {
    let (tx, rx) = mpsc::channel();
    match std::thread::Builder::new().name(name.into()).spawn(move || {
        work();
        let _ = tx.send(()); // the receiver is gone only when nobody waits any more
    }) {
        Ok(_) => Some(rx),
        Err(e) => {
            eprintln!("lumen: could not start {name}: {e}");
            None
        }
    }
}

/// Waits up to `wait` for a signalled job. True when it finished in time.
pub(crate) fn wait_signalled(rx: Receiver<()>, wait: Duration) -> bool {
    match rx.recv_timeout(wait) {
        Ok(()) => true,
        Err(RecvTimeoutError::Timeout) => false,
        Err(RecvTimeoutError::Disconnected) => {
            eprintln!("lumen: a background save stopped early");
            true
        }
    }
}

/// Called as the app exits (the window is gone): lets the close-time placement write finish.
pub fn finish_save(app: &AppHandle) {
    let Some(mem) = app.try_state::<WindowMemory>() else { return };
    let Some(rx) = lock(&mem.saving).take() else { return };
    if !wait_signalled(rx, SAVE_WAIT) {
        eprintln!("lumen: the window placement was not saved within {} s (database busy)", SAVE_WAIT.as_secs());
    }
}

pub fn save_placement(db: &Db, p: &Placement) -> Result<(), MediaError> {
    let raw = serde_json::to_string(p).map_err(|e| MediaError::Io(format!("cannot encode window placement: {e}")))?;
    db.set_setting(SETTING_PLACEMENT, &raw)
}

pub fn load_placement(db: &Db) -> Result<Option<Placement>, MediaError> {
    Ok(db.get_setting(SETTING_PLACEMENT)?.as_deref().and_then(Placement::parse))
}

/// Moves the still hidden window to its saved place (Windows moves an off-screen rectangle back
/// onto a monitor). Fullscreen is never restored.
pub fn restore(window: &WebviewWindow, db: &Db) {
    let p = match load_placement(db) {
        Ok(Some(p)) => p,
        Ok(None) => return,
        Err(e) => {
            eprintln!("lumen: could not read the saved window placement: {e}");
            return;
        }
    };
    let Ok(h) = hwnd(window) else { return };
    let wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_HIDE.0 as u32,
        ptMinPosition: POINT { x: -1, y: -1 },
        ptMaxPosition: POINT { x: -1, y: -1 },
        rcNormalPosition: RECT { left: p.left, top: p.top, right: p.right, bottom: p.bottom },
        ..Default::default()
    };
    // SAFETY: `wp` is a correctly sized WINDOWPLACEMENT for a window of this process.
    if let Err(e) = unsafe { SetWindowPlacement(h, &wp) } {
        eprintln!("lumen: could not restore the window placement: {e}");
        return;
    }
    if let Some(mem) = window.try_state::<WindowMemory>() {
        mem.show_maximized.store(p.maximized, Ordering::SeqCst);
        *lock(&mem.last) = Some(p);
    }
}

/// Shows and focuses the window once (maximized if it was). `why` goes to the log.
pub fn show_once(app: &AppHandle, why: &'static str) {
    let Some(mem) = app.try_state::<WindowMemory>() else { return };
    if mem.shown.swap(true, Ordering::SeqCst) {
        return;
    }
    let maximized = mem.show_maximized.load(Ordering::SeqCst);
    let handle = app.clone();
    let res = app.run_on_main_thread(move || {
        let Some(w) = handle.get_webview_window("main") else {
            eprintln!("lumen: main window not found when showing it");
            return;
        };
        match hwnd(&w) {
            Ok(h) => {
                let cmd: SHOW_WINDOW_CMD = if maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL };
                // SAFETY: `h` is this process's live main window. The return value is the previous
                // visibility, not an error.
                let _ = unsafe { ShowWindow(h, cmd) };
                // The window library keeps its own note of what is visible. Without this it still
                // believes the window is hidden, and hides it at the first change to fullscreen.
                if let Err(e) = w.show() {
                    eprintln!("lumen: could not show the window: {e}");
                }
            }
            Err(e) => {
                eprintln!("lumen: {e}; showing the window without its saved state");
                if let Err(e) = w.show() {
                    eprintln!("lumen: could not show the window: {e}");
                }
            }
        }
        if let Err(e) = w.set_focus() {
            eprintln!("lumen: could not focus the window: {e}");
        }
    });
    if let Err(e) = res {
        eprintln!("lumen: could not show the window: {e}");
    }
    let now = Instant::now();
    let setup = SETUP_DONE.get().map(|t| ms_since_start(*t)).unwrap_or(0);
    eprintln!("lumen: startup {} ms (setup {setup} ms), shown by {why}", ms_since_start(now));
}

/// Shows the window after `SHOW_FALLBACK` if the page has not done it.
pub fn spawn_show_fallback(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("show-fallback".into()).spawn(move || {
        std::thread::sleep(SHOW_FALLBACK);
        if app.try_state::<WindowMemory>().is_some_and(|m| !m.shown.load(Ordering::SeqCst)) {
            eprintln!("lumen: the page did not report ready within {} s", SHOW_FALLBACK.as_secs());
            show_once(&app, "the fallback timer");
        }
    });
    if let Err(e) = spawned {
        eprintln!("lumen: could not start the show fallback ({e}); showing the window now");
    }
}

/// The page has painted its first real screen: show the window.
#[tauri::command]
pub fn app_ready(app: AppHandle) {
    show_once(&app, "the page");
}

/// How long "Stop and close" waits for a running video or sound save to stop and clean up.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Whether a video or sound is being saved now: closing the window would cut it off and leave
/// a hidden partial file.
pub fn media_save_running() -> bool {
    lock(&crate::video_commands::RUNNING).is_some()
}

/// What closing now would cut off, said whole (None: nothing, close). `photos` counts the photo
/// saves queued or running.
pub fn close_reason(media: bool, photos: usize) -> Option<String> {
    let counted = |n: usize| if n == 1 { "1 photo".to_string() } else { format!("{n} photos") };
    match (media, photos) {
        (false, 0) => None,
        (true, 0) => Some("A video or sound is still being saved. Closing now stops it, and the unfinished file is removed.".into()),
        (false, n) => Some(format!(
            "{} {} still being saved. Closing now finishes the one being written and skips the rest.",
            counted(n),
            if n == 1 { "is" } else { "are" }
        )),
        (true, n) => Some(format!(
            "A video or sound and {} are still being saved. Closing now stops them, and unfinished files are removed.",
            counted(n)
        )),
    }
}

/// Asked before the window closes.
#[tauri::command]
pub fn close_blockers(st: tauri::State<'_, AppState>) -> Option<String> {
    close_reason(media_save_running(), st.export.pending())
}

/// Stops the running video or sound save and the queued photo saves, then waits until the media
/// save has removed its partial file and the photo being written is done. Returns false if
/// something was still running after `wait`.
pub fn stop_saves_impl(export: Option<&crate::edit::export::ExportQueue>, wait: Duration) -> bool {
    if let Some(cancel) = lock(&crate::video_commands::RUNNING).as_ref() {
        cancel.store(true, Ordering::Relaxed);
    }
    if let Some(q) = export {
        q.cancel_all();
    }
    let until = Instant::now() + wait;
    while media_save_running() || export.is_some_and(|q| q.pending() > 0) {
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[tauri::command]
pub async fn stop_saves(app: AppHandle) -> Result<bool, MediaError> {
    let stopped = tauri::async_runtime::spawn_blocking(move || {
        let st = app.try_state::<AppState>();
        stop_saves_impl(st.as_ref().map(|s| &s.export), STOP_WAIT)
    })
    .await
    .map_err(|e| MediaError::Io(format!("background task failed: {e}")))?;
    if !stopped {
        eprintln!("lumen: a save did not stop within {} s; closing anyway", STOP_WAIT.as_secs());
    }
    Ok(stopped)
}

/// Turns off WebView2's browser keys (F5/Ctrl+R reload, Ctrl+P print, Ctrl+F find, ...). Editing
/// keys (Ctrl+C/V/X/Z/A) keep working in text fields.
pub fn configure_webview(window: &WebviewWindow) {
    let res = window.with_webview(|wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
        use windows::core::Interface;
        // SAFETY: COM calls on the webview's own controller, on the thread `with_webview` runs us on.
        let r = unsafe {
            wv.controller()
                .CoreWebView2()
                .and_then(|core| core.Settings())
                .and_then(|s| s.cast::<ICoreWebView2Settings3>())
                .and_then(|s3| s3.SetAreBrowserAcceleratorKeysEnabled(false))
        };
        if let Err(e) = r {
            eprintln!("lumen: could not turn off the webview's browser keys: {e}");
        }
    });
    if let Err(e) = res {
        eprintln!("lumen: could not reach the webview to configure it: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT_FLAGS;

    #[test]
    fn close_time_save_runs_off_the_calling_thread_and_is_awaited() {
        let caller = std::thread::current().id();
        let (seen_tx, seen_rx) = mpsc::channel();
        let rx = spawn_signalled("test-save", move || {
            std::thread::sleep(Duration::from_millis(50));
            seen_tx.send(std::thread::current().id()).unwrap();
        })
        .unwrap();
        assert!(wait_signalled(rx, Duration::from_secs(5)));
        assert_ne!(seen_rx.recv().unwrap(), caller);
    }

    #[test]
    fn a_stuck_save_does_not_hold_the_exit() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let rx = spawn_signalled("test-stuck", move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        })
        .unwrap();
        let t = Instant::now();
        assert!(!wait_signalled(rx, Duration::from_millis(50)));
        assert!(t.elapsed() < Duration::from_secs(2));
        release_tx.send(()).unwrap();
    }

    fn p(l: i32, t: i32, r: i32, b: i32) -> Placement {
        Placement { left: l, top: t, right: r, bottom: b, maximized: false }
    }

    #[test]
    fn stopping_a_media_save_sets_its_cancel_flag_and_waits() {
        use std::sync::Arc;
        let cancel = Arc::new(AtomicBool::new(false));
        *lock(&crate::video_commands::RUNNING) = Some(cancel.clone());
        assert!(media_save_running());
        // The "export" ends shortly after it sees the flag.
        let flag = cancel.clone();
        let worker = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            *lock(&crate::video_commands::RUNNING) = None;
        });
        assert!(stop_saves_impl(None, Duration::from_secs(5)));
        worker.join().unwrap();
        assert!(cancel.load(Ordering::Relaxed));
        assert!(!media_save_running());
        assert!(stop_saves_impl(None, Duration::from_millis(1)), "nothing running stops at once");
    }

    #[test]
    fn close_reasons_say_what_is_being_saved() {
        assert_eq!(close_reason(false, 0), None);
        assert!(close_reason(true, 0).unwrap().starts_with("A video or sound is still being saved."));
        assert!(close_reason(false, 1).unwrap().starts_with("1 photo is still being saved."));
        assert!(close_reason(false, 4).unwrap().starts_with("4 photos are still being saved."));
        assert!(close_reason(true, 2).unwrap().starts_with("A video or sound and 2 photos are still being saved."));
    }

    #[test]
    fn placement_roundtrips_through_the_setting() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(load_placement(&db).unwrap(), None);
        let saved = Placement { maximized: true, ..p(100, 50, 1420, 930) };
        save_placement(&db, &saved).unwrap();
        assert_eq!(load_placement(&db).unwrap(), Some(saved));
    }

    #[test]
    fn damaged_or_tiny_placements_are_ignored() {
        assert_eq!(Placement::parse("not json"), None);
        assert_eq!(Placement::parse(r#"{"left":0}"#), None);
        assert!(!p(0, 0, 100, 100).is_sane());
        assert!(!p(0, 0, 40_000, 900).is_sane());
        assert!(!p(-50_000, 0, -49_000, 900).is_sane());
        // A second monitor left of the primary has negative coordinates.
        assert!(p(-1920, 0, -600, 880).is_sane());
    }

    #[test]
    fn maximized_is_read_from_show_cmd_and_restore_flag() {
        let mut wp = WINDOWPLACEMENT {
            showCmd: SW_SHOWMAXIMIZED.0 as u32,
            rcNormalPosition: RECT { left: 1, top: 2, right: 1001, bottom: 802 },
            ..Default::default()
        };
        assert_eq!(Placement::from_win32(&wp), Placement { maximized: true, ..p(1, 2, 1001, 802) });
        wp.showCmd = SW_SHOWNORMAL.0 as u32;
        assert!(!Placement::from_win32(&wp).maximized);
        wp.showCmd = SW_SHOWMINIMIZED.0 as u32;
        assert!(!Placement::from_win32(&wp).maximized);
        wp.flags = WINDOWPLACEMENT_FLAGS(WPF_RESTORETOMAXIMIZED.0);
        assert!(Placement::from_win32(&wp).maximized);
    }
}
