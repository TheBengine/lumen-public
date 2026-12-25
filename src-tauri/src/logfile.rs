//! Crash-safe log file in `%LOCALAPPDATA%\Lumen\logs`.
//!
//! Release builds have no console (`windows_subsystem = "windows"`), so stderr is pointed at
//! `lumen.log`: Rust's Windows stderr asks `GetStdHandle` on every write, so every existing
//! `eprintln!("lumen: ...")` lands in the file without call-site changes. Panics are written there
//! too, with a backtrace. Debug builds keep stderr on the console and only add the panic hook.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const LOG_NAME: &str = "lumen.log";
/// The log rotates when it is larger than this at start.
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
/// Older logs kept next to it: lumen.1.log (newest) .. lumen.2.log.
const KEEP_OLD: u32 = 2;
/// Lines the web layer may log per second; the rest are counted and reported once.
const FRONTEND_LINES_PER_SEC: u32 = 50;
const FRONTEND_MAX_CHARS: usize = 4000;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Where the log file is (set by `init`).
pub fn log_path() -> Option<&'static Path> {
    LOG_PATH.get().map(PathBuf::as_path)
}

/// Rotates `dir\lumen.log` when it is over `max` bytes: lumen.log → lumen.1.log → lumen.2.log.
pub(crate) fn rotate(dir: &Path, max: u64) -> std::io::Result<()> {
    let current = dir.join(LOG_NAME);
    match fs::metadata(&current) {
        Ok(md) if md.len() > max => {}
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let old = |n: u32| dir.join(format!("lumen.{n}.log"));
    let oldest = old(KEEP_OLD);
    if oldest.exists() {
        fs::remove_file(&oldest)?;
    }
    for n in (1..KEEP_OLD).rev() {
        if old(n).exists() {
            fs::rename(old(n), old(n + 1))?;
        }
    }
    fs::rename(&current, old(1))
}

/// Local time as `2026-11-26 14:03:07.123`.
pub fn timestamp() -> String {
    // SAFETY: GetLocalTime only fills the returned struct.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// Windows version as "24H2 (build 26100.2894)", read from the registry; `None` if unreadable.
pub fn os_build() -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};
    let key = HSTRING::from(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let read_sz = |name: &str| -> Option<String> {
        let mut buf = [0u16; 128];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: the buffer and its byte length are valid for the call.
        let r = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, &key, &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
        };
        if r.is_err() {
            return None;
        }
        let chars = (len as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..chars]))
    };
    let build = read_sz("CurrentBuild")?;
    let mut ubr = 0u32;
    let mut len = 4u32;
    // SAFETY: `ubr` is a valid 4-byte buffer.
    let ubr_ok = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("UBR"), RRF_RT_REG_DWORD, None, Some((&mut ubr as *mut u32).cast()), Some(&mut len))
    }
    .is_ok();
    let build = if ubr_ok { format!("{build}.{ubr}") } else { build };
    Some(match read_sz("DisplayVersion") {
        Some(v) => format!("{v} (build {build})"),
        None => format!("build {build}"),
    })
}

/// Opens the log (rotating it first) and, in release builds, sends stderr there. Installs the
/// panic hook in every build. Returns the log path, or the reason it could not be opened (stderr
/// then stays where it was).
pub fn init(dir: &Path) -> Result<PathBuf, String> {
    install_panic_hook();
    fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    if let Err(e) = rotate(dir, MAX_LOG_BYTES) {
        // Keep logging into the big file rather than not at all.
        eprintln!("lumen: could not rotate the log in {}: {e}", dir.display());
    }
    let path = dir.join(LOG_NAME);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("could not open {}: {e}", path.display()))?;
    writeln!(file, "\n==== {} Lumen {} ====", timestamp(), env!("CARGO_PKG_VERSION"))
        .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    if !cfg!(debug_assertions) {
        redirect_stderr(file)?;
    }
    let _ = LOG_PATH.set(path.clone());
    Ok(path)
}

/// Points the process's stderr handle at `file`. The file is leaked on purpose: it must stay open
/// for the life of the process.
fn redirect_stderr(file: File) -> Result<(), String> {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
    let raw = file.into_raw_handle();
    // SAFETY: `raw` is a valid, open file handle that is never closed.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, HANDLE(raw)) }.map_err(|e| format!("could not redirect stderr: {e}"))
}

fn install_panic_hook() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        std::panic::set_hook(Box::new(|info| {
            let bt = std::backtrace::Backtrace::force_capture();
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed");
            eprintln!("lumen: {} panic on thread '{name}': {info}\n{bt}", timestamp());
            let _ = std::io::stderr().flush();
        }));
    });
}

/// A per-second line budget for the web layer's log lines.
pub(crate) struct RateLimit {
    window_start: Option<Instant>,
    used: u32,
    dropped: u32,
    per_sec: u32,
}

pub(crate) enum Admit {
    /// Write the line; `dropped` lines were refused in the window before.
    Yes { dropped: u32 },
    No,
}

impl RateLimit {
    pub(crate) const fn new(per_sec: u32) -> Self {
        RateLimit { window_start: None, used: 0, dropped: 0, per_sec }
    }

    pub(crate) fn admit(&mut self, now: Instant) -> Admit {
        let fresh = match self.window_start {
            Some(start) => now.duration_since(start) >= Duration::from_secs(1),
            None => true,
        };
        if fresh {
            self.window_start = Some(now);
            self.used = 0;
        }
        if self.used >= self.per_sec {
            self.dropped += 1;
            return Admit::No;
        }
        self.used += 1;
        Admit::Yes { dropped: std::mem::take(&mut self.dropped) }
    }
}

/// One line from the web layer, cleaned for the log: single line, capped length.
pub(crate) fn frontend_line(level: &str, message: &str) -> String {
    let level = match level {
        "error" | "warn" | "info" => level,
        _ => "info",
    };
    let mut text: String = message.replace(['\r', '\n'], " ⏎ ");
    if text.chars().count() > FRONTEND_MAX_CHARS {
        text = text.chars().take(FRONTEND_MAX_CHARS).collect::<String>() + "…";
    }
    format!("lumen: web {level}: {text}")
}

static FRONTEND_LIMIT: Mutex<RateLimit> = Mutex::new(RateLimit::new(FRONTEND_LINES_PER_SEC));

/// Writes a web-layer line to the log (stderr), at most 50 per second.
pub fn log_frontend_impl(level: &str, message: &str) {
    let admit = FRONTEND_LIMIT.lock().unwrap_or_else(|e| e.into_inner()).admit(Instant::now());
    if let Admit::Yes { dropped } = admit {
        if dropped > 0 {
            eprintln!("lumen: web: {dropped} more line(s) were dropped (over {FRONTEND_LINES_PER_SEC}/s)");
        }
        eprintln!("{}", frontend_line(level, message));
    }
}

/// Async so the write never runs on the UI thread (a sync command does in Tauri 2).
#[tauri::command]
pub async fn log_frontend(level: String, message: String) {
    log_frontend_impl(&level, &message);
}

/// Shows the log file in Explorer.
#[tauri::command]
pub async fn open_log_folder() -> Result<(), crate::error::MediaError> {
    let path = log_path()
        .ok_or_else(|| crate::error::MediaError::Io("the log file is not available".into()))?
        .to_path_buf();
    tauri::async_runtime::spawn_blocking(move || tauri_plugin_opener::reveal_item_in_dir(&path))
        .await
        .map_err(|e| crate::error::MediaError::Io(format!("background task failed: {e}")))?
        .map_err(|e| crate::error::MediaError::Io(format!("could not show the log folder: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_log_is_not_rotated() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(LOG_NAME), b"short").unwrap();
        rotate(dir.path(), 100).unwrap();
        assert!(dir.path().join(LOG_NAME).exists());
        assert!(!dir.path().join("lumen.1.log").exists());
    }

    #[test]
    fn missing_log_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        rotate(dir.path(), 100).unwrap();
    }

    #[test]
    fn big_log_rotates_and_keeps_two() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::write(d.join("lumen.2.log"), b"oldest").unwrap();
        fs::write(d.join("lumen.1.log"), b"older").unwrap();
        fs::write(d.join(LOG_NAME), vec![b'x'; 200]).unwrap();
        rotate(d, 100).unwrap();
        assert!(!d.join(LOG_NAME).exists());
        assert_eq!(fs::read(d.join("lumen.1.log")).unwrap().len(), 200);
        assert_eq!(fs::read(d.join("lumen.2.log")).unwrap(), b"older");
        assert!(!d.join("lumen.3.log").exists());
    }

    #[test]
    fn rate_limit_allows_fifty_a_second_and_reports_drops() {
        let mut r = RateLimit::new(50);
        let t0 = Instant::now();
        for _ in 0..50 {
            assert!(matches!(r.admit(t0), Admit::Yes { dropped: 0 }));
        }
        assert!(matches!(r.admit(t0), Admit::No));
        assert!(matches!(r.admit(t0 + Duration::from_millis(500)), Admit::No));
        match r.admit(t0 + Duration::from_millis(1001)) {
            Admit::Yes { dropped } => assert_eq!(dropped, 2),
            Admit::No => panic!("a new second must admit"),
        }
    }

    #[test]
    fn frontend_lines_are_one_line_and_capped() {
        assert_eq!(frontend_line("error", "a\nb"), "lumen: web error: a ⏎ b");
        assert_eq!(frontend_line("weird", "x"), "lumen: web info: x");
        let long = "y".repeat(5000);
        let line = frontend_line("warn", &long);
        assert!(line.chars().count() < 4100);
        assert!(line.ends_with('…'));
    }

    #[test]
    fn os_build_is_read() {
        let v = os_build().expect("Windows version in the registry");
        assert!(v.contains("build "), "{v}");
    }

    #[test]
    fn timestamp_has_date_and_millis() {
        let t = timestamp();
        assert_eq!(t.len(), 23, "{t}");
        assert_eq!(&t[4..5], "-");
        assert_eq!(&t[19..20], ".");
    }
}
