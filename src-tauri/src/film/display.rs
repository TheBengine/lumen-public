//! The screen's refresh rate while a film plays, and what happens to the computer after it.

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, CDS_FULLSCREEN, CDS_TYPE, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};

use super::{lock, AfterFilm};

/// How far off an even multiple of the film's rate a screen rate may be (23.976 on 24 Hz is 0.1 %).
const CLOSE: f64 = 0.0015;
/// Off by less than this is the same rate, written with fewer decimals.
const EXACT: f64 = 0.0002;

/// The device whose rate Lumen changed.
static CHANGED: Mutex<Option<Vec<u16>>> = Mutex::new(None);

/// Windows names 23.976, 29.97 and 59.94 Hz by the whole number below.
fn real_rates(hz: u32) -> [f64; 2] {
    let f = f64::from(hz);
    match hz {
        23 | 29 | 47 | 59 | 71 | 119 | 143 | 239 => [f64::from(hz + 1) / 1.001, f],
        _ => [f, f],
    }
}

/// How far `hz` is from showing every frame of `fps` equally long; `None` below the film's rate.
fn unevenness(hz: u32, fps: f64) -> Option<f64> {
    real_rates(hz)
        .into_iter()
        .filter_map(|r| {
            let times = (r / fps).round();
            (times >= 1.0).then(|| (r / fps / times - 1.0).abs())
        })
        .min_by(f64::total_cmp)
}

/// The best of the screen's `rates` for a film of `fps`: an exact multiple before a close one,
/// then the fastest. `None` when the rate it has suits the film already, or no rate does.
pub fn best_rate(rates: &[u32], now: u32, fps: f64) -> Option<u32> {
    if !(10.0..=240.0).contains(&fps) {
        return None;
    }
    let off = |hz: u32| unevenness(hz, fps).filter(|u| *u <= CLOSE);
    if off(now).is_some() {
        return None;
    }
    rates.iter().copied().filter_map(|hz| off(hz).map(|u| (u <= EXACT, hz))).max().map(|(_, hz)| hz)
}

fn modes(device: PCWSTR, which: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut m = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: a zero-terminated device name and a DEVMODEW of the size it says.
    unsafe { EnumDisplaySettingsW(device, which, &mut m) }.as_bool().then_some(m)
}

pub fn match_rate(window: HWND, fps: f64) -> Result<Option<u32>, String> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: a live window of this process; `info` says its size.
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>()).ok().map_err(|e| e.to_string())?;
    }
    let device = PCWSTR(info.szDevice.as_ptr());
    // From film to film the changed rate stays; on another screen the first one gets its own back.
    let elsewhere = lock(&CHANGED).as_ref().is_some_and(|d| d.as_slice() != info.szDevice.as_slice());
    if elsewhere {
        restore_rate()?;
    }
    let now = modes(device, ENUM_CURRENT_SETTINGS).ok_or("the screen's mode could not be read")?;
    let same = |m: &DEVMODEW| {
        // SAFETY: the display members of these unions are the ones display modes fill in.
        let flags = unsafe { (m.Anonymous2.dmDisplayFlags, now.Anonymous2.dmDisplayFlags) };
        m.dmPelsWidth == now.dmPelsWidth && m.dmPelsHeight == now.dmPelsHeight && m.dmBitsPerPel == now.dmBitsPerPel && flags.0 == flags.1
    };
    let rates: Vec<u32> = (0..).map_while(|i| modes(device, ENUM_DISPLAY_SETTINGS_MODE(i))).filter(same).map(|m| m.dmDisplayFrequency).collect();
    let Some(hz) = best_rate(&rates, now.dmDisplayFrequency, fps) else { return Ok(None) };
    let mode = DEVMODEW { dmDisplayFrequency: hz, dmFields: DM_DISPLAYFREQUENCY, ..now };
    // SAFETY: a mode the screen listed. CDS_FULLSCREEN: Windows undoes it when Lumen ends, whatever ends it.
    let r = unsafe { ChangeDisplaySettingsExW(device, Some(&mode), None, CDS_FULLSCREEN, None) };
    if r != DISP_CHANGE_SUCCESSFUL {
        return Err(format!("the screen did not change to {hz} Hz ({})", r.0));
    }
    *lock(&CHANGED) = Some(info.szDevice.to_vec());
    Ok(Some(hz))
}

pub fn restore_rate() -> Result<(), String> {
    let Some(device) = lock(&CHANGED).take() else { return Ok(()) };
    // SAFETY: the zero-terminated name Windows gave; no mode means the one stored for the screen.
    let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(device.as_ptr()), None, None, CDS_TYPE(0), None) };
    if r == DISP_CHANGE_SUCCESSFUL {
        Ok(())
    } else {
        Err(format!("the screen's own rate could not be put back ({})", r.0))
    }
}

pub fn power(action: AfterFilm) -> Result<(), String> {
    let run = |exe: &str, args: &[&str]| {
        let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
        let status = crate::ffmpeg::command(&std::path::Path::new(&system).join("System32").join(exe)).args(args).status().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{exe}: {status}"))
        }
    };
    match action {
        // Not forced: a program with unsaved work can still hold the shutdown back.
        AfterFilm::ShutDown => run("shutdown.exe", &["/s", "/t", "0"]),
        AfterFilm::Sleep => {
            // SAFETY: plain flags: sleep rather than hibernate, wake timers stay on.
            if unsafe { windows::Win32::System::Power::SetSuspendState(false, false, false) } {
                Ok(())
            } else {
                Err(windows::core::Error::from_thread().to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn films_get_an_even_rate() {
        let tv = [23, 24, 25, 29, 30, 50, 59, 60];
        assert_eq!(best_rate(&tv, 60, 24000.0 / 1001.0), Some(23)); // Windows' name for 23.976 Hz
        assert_eq!(best_rate(&[24, 60], 60, 24000.0 / 1001.0), Some(24)); // 0.1 % off: one frame every 42 s
        assert_eq!(best_rate(&tv, 60, 25.0), Some(50));
        assert_eq!(best_rate(&tv, 60, 24.0), Some(24));
        assert_eq!(best_rate(&tv, 60, 30.0), None);
        assert_eq!(best_rate(&tv, 59, 60000.0 / 1001.0), None);
        let fast = [60, 120, 144, 165];
        assert_eq!(best_rate(&fast, 165, 24.0), Some(144));
        assert_eq!(best_rate(&fast, 165, 60.0), Some(120));
        assert_eq!(best_rate(&fast, 144, 24.0), None);
        assert_eq!(best_rate(&[60], 60, 25.0), None);
        assert_eq!(best_rate(&tv, 60, 0.0), None);
        assert_eq!(best_rate(&tv, 60, f64::NAN), None);
    }
}
