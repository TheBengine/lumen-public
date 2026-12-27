//! The small player: Lumen's window without its frame, on top of the others in the corner of the
//! screen it was on. Its place is never stored; leaving it gives the window back as it was.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, SetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWNORMAL, WINDOWPLACEMENT,
};

use crate::commands::lock;
use crate::error::MediaError;

/// The longest side of the picture and its height, before the screen's scaling.
const WIDTH: f64 = 480.0;
const HEIGHT: f64 = 360.0;
const SMALLEST: LogicalSize<f64> = LogicalSize::new(200.0, 112.0);
/// The normal window's smallest size (tauri.conf.json).
const WINDOW_SMALLEST: LogicalSize<f64> = LogicalSize::new(520.0, 420.0);
const MARGIN: f64 = 16.0;

/// The window's placement before it became small.
static BEFORE: Mutex<Option<WINDOWPLACEMENT>> = Mutex::new(None);
static ON: AtomicBool = AtomicBool::new(false);

/// Whether the window is the small player: its place is not the window's own then.
pub fn is_on() -> bool {
    ON.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// The bottom right corner of a screen's `work` area, for a picture `ratio` times as wide as high.
fn corner(work: Rect, scale: f64, ratio: f64) -> Rect {
    let ratio = if ratio.is_finite() { ratio.clamp(0.4, 3.0) } else { 16.0 / 9.0 };
    let width = WIDTH.min(HEIGHT * ratio).max(SMALLEST.width);
    let height = (width / ratio).clamp(SMALLEST.height, HEIGHT);
    let px = |v: f64| (v * scale).round();
    let (w, h, m) = (px(width).min(f64::from(work.width)), px(height).min(f64::from(work.height)), px(MARGIN));
    let at = |start: i32, length: u32, size: f64| start + (f64::from(length) - size - m).max(0.0) as i32;
    Rect { x: at(work.x, work.width, w), y: at(work.y, work.height, h), width: w as u32, height: h as u32 }
}

fn failed(e: impl std::fmt::Display) -> MediaError {
    MediaError::Io(format!("the small player: {e}"))
}

fn shrink(w: &WebviewWindow, ratio: f64) -> Result<(), MediaError> {
    w.set_fullscreen(false).map_err(failed)?;
    crate::window_state::remember(w);
    let mut before = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: a live window of this process and a WINDOWPLACEMENT of the size it says.
    unsafe { GetWindowPlacement(w.hwnd().map_err(failed)?, &mut before) }.map_err(failed)?;
    let screen = w.current_monitor().map_err(failed)?.ok_or_else(|| failed("no screen"))?;
    let area = screen.work_area();
    let work = Rect { x: area.position.x, y: area.position.y, width: area.size.width, height: area.size.height };
    let to = corner(work, screen.scale_factor(), ratio);
    *lock(&BEFORE) = Some(before);
    ON.store(true, Ordering::Release);
    let change = || -> tauri::Result<()> {
        w.unmaximize()?;
        w.set_min_size(Some(SMALLEST))?;
        w.set_decorations(false)?;
        w.set_always_on_top(true)?;
        w.set_size(PhysicalSize::new(to.width, to.height))?;
        w.set_position(PhysicalPosition::new(to.x, to.y))
    };
    change().map_err(|e| {
        // Half small is no use: the window goes back to what it was.
        if let Err(e) = grow(w, false) {
            eprintln!("lumen: {e}");
        }
        failed(e)
    })
}

fn grow(w: &WebviewWindow, on_top: bool) -> Result<(), MediaError> {
    let Some(mut before) = lock(&BEFORE).take() else { return Ok(()) };
    let change = || -> tauri::Result<()> {
        w.set_decorations(true)?;
        w.set_always_on_top(on_top)?;
        w.set_min_size(Some(WINDOW_SMALLEST))
    };
    let changed = change().map_err(failed);
    let maximized = before.showCmd == SW_SHOWMAXIMIZED.0 as u32;
    before.showCmd = if maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL }.0 as u32;
    // SAFETY: as above.
    let placed = w.hwnd().map_err(failed).and_then(|h| unsafe { SetWindowPlacement(h, &before) }.map_err(failed));
    ON.store(false, Ordering::Release);
    changed.and(placed)
}

/// Makes the window the small player, or (`on` false) what it was before; `on_top` is whether the
/// normal window stays on top. Runs on the main thread, which owns the window.
#[tauri::command]
pub fn mini_player(app: AppHandle, on: bool, ratio: f64, on_top: bool) -> Result<(), MediaError> {
    let w = app.get_webview_window("main").ok_or_else(|| failed("the main window is gone"))?;
    match (on, is_on()) {
        (true, false) => shrink(&w, ratio),
        (false, true) => grow(&w, on_top),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect { x: 0, y: 0, width: 2560, height: 1400 };

    #[test]
    fn a_wide_film_sits_in_the_bottom_right_corner() {
        assert_eq!(corner(WORK, 1.0, 16.0 / 9.0), Rect { x: 2560 - 480 - 16, y: 1400 - 270 - 16, width: 480, height: 270 });
        assert_eq!(corner(WORK, 1.5, 16.0 / 9.0), Rect { x: 2560 - 720 - 24, y: 1400 - 405 - 24, width: 720, height: 405 });
    }

    #[test]
    fn it_follows_the_screen_it_is_on_and_never_leaves_it() {
        let left = Rect { x: -1080, y: 200, width: 1080, height: 1880 };
        let r = corner(left, 1.0, 16.0 / 9.0);
        assert_eq!((r.x, r.y), (-1080 + 1080 - 480 - 16, 200 + 1880 - 270 - 16));
        let tiny = Rect { x: 0, y: 0, width: 300, height: 150 };
        assert_eq!(corner(tiny, 1.0, 16.0 / 9.0), Rect { x: 0, y: 0, width: 300, height: 150 });
    }

    #[test]
    fn upright_and_odd_shapes_stay_usable() {
        for ratio in [9.0 / 16.0, 0.01, 100.0, f64::NAN] {
            let r = corner(WORK, 1.0, ratio);
            assert!((200..=480).contains(&r.width) && (112..=360).contains(&r.height), "{ratio}: {r:?}");
        }
    }
}
