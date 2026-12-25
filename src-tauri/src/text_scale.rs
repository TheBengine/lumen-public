//! Windows' text size (Settings > Accessibility > Text size), which WebView2 does not follow on
//! its own: read from the registry, sent to the page at start and whenever it changes.

use crate::error::MediaError;
use tauri::{AppHandle, Emitter};
use windows::core::w;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE,
    REG_NOTIFY_CHANGE_LAST_SET, RRF_RT_REG_DWORD,
};

/// Event carrying the new factor (a number, 1.0 = 100 %).
pub const EVENT: &str = "text-scale";

/// Windows' range for the setting, in percent.
const MIN_PERCENT: u32 = 100;
const MAX_PERCENT: u32 = 225;

/// The factor for a stored percentage; out-of-range values are clamped to Windows' range.
pub fn factor(percent: u32) -> f64 {
    f64::from(percent.clamp(MIN_PERCENT, MAX_PERCENT)) / 100.0
}

/// The current text size factor; 1.0 when the user never changed it (no value stored).
pub fn read() -> Result<f64, MediaError> {
    let mut value = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: reads one DWORD into a local of that size.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Accessibility"),
            w!("TextScaleFactor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut len),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(1.0);
    }
    if err != ERROR_SUCCESS {
        return Err(MediaError::Io(format!("could not read the Windows text size: {}", windows::core::Error::from(err.to_hresult()))));
    }
    Ok(factor(value))
}

/// The factor for the page's first screen; a failure is logged and the page keeps 100 %.
pub fn read_or_default() -> f64 {
    read().unwrap_or_else(|e| {
        eprintln!("lumen: {e}");
        1.0
    })
}

/// Watches the setting on a background thread and sends `EVENT` when it changes.
pub fn watch(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("text-scale".into()).spawn(move || {
        let mut key = HKEY::default();
        // SAFETY: opens a key handle this thread owns and closes on every exit path below.
        let err = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Accessibility"), None, KEY_NOTIFY | KEY_QUERY_VALUE, &mut key) };
        if err != ERROR_SUCCESS {
            eprintln!("lumen: text size changes are not followed (Accessibility key: {})", windows::core::Error::from(err.to_hresult()));
            return;
        }
        let mut last = read_or_default();
        loop {
            // SAFETY: blocks until a value under the open key changes.
            let err = unsafe { RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, None, false) };
            if err != ERROR_SUCCESS {
                eprintln!("lumen: stopped following the text size: {}", windows::core::Error::from(err.to_hresult()));
                break;
            }
            let now = read_or_default();
            if (now - last).abs() > f64::EPSILON {
                last = now;
                if let Err(e) = app.emit(EVENT, now) {
                    eprintln!("lumen: could not send the new text size: {e}");
                }
            }
        }
        // SAFETY: the handle opened above.
        let closed = unsafe { RegCloseKey(key) };
        if closed != ERROR_SUCCESS {
            eprintln!("lumen: could not close the Accessibility key: {}", windows::core::Error::from(closed.to_hresult()));
        }
    });
    if let Err(e) = spawned {
        eprintln!("lumen: could not start following the text size: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factors_stay_in_windows_range() {
        assert_eq!(factor(100), 1.0);
        assert_eq!(factor(150), 1.5);
        assert_eq!(factor(225), 2.25);
        assert_eq!(factor(0), 1.0);
        assert_eq!(factor(500), 2.25);
    }

    #[test]
    fn reading_the_real_setting_gives_a_factor() {
        let f = read().unwrap();
        assert!((1.0..=2.25).contains(&f), "{f}");
    }
}
