//! What the Settings dialog shows that has no command elsewhere: the start-up choice, the cache
//! sizes (with Clear) and the About facts. Hidden files, private mode, viewer and edit settings keep
//! their own commands and keys.

use crate::commands::{blocking, lock};
use crate::db::Db;
use crate::error::MediaError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tauri::AppHandle;

pub const SETTING_STARTUP: &str = "app.startup";

/// What Lumen shows when it starts without a file or folder to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StartupMode {
    /// The folder that was open last (default).
    LastFolder,
    /// The start screen (places and recent folders).
    StartScreen,
}

pub fn startup_mode(db: &Db) -> Result<StartupMode, MediaError> {
    Ok(match db.get_setting(SETTING_STARTUP)?.as_deref() {
        None | Some("lastFolder") => StartupMode::LastFolder,
        Some("startScreen") => StartupMode::StartScreen,
        Some(other) => {
            eprintln!("lumen: ignoring unreadable setting {SETTING_STARTUP} ({other})");
            StartupMode::LastFolder
        }
    })
}

pub fn set_startup_mode_impl(db: &Db, mode: StartupMode) -> Result<(), MediaError> {
    db.set_setting(
        SETTING_STARTUP,
        match mode {
            StartupMode::LastFolder => "lastFolder",
            StartupMode::StartScreen => "startScreen",
        },
    )
}

/// The caches under `%LOCALAPPDATA%\Lumen`, as (folder, file extensions of finished entries).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CacheKind {
    Thumbs,
    Videos,
    Sounds,
    /// Decoded film sound tracks (sound_cache.rs): FLAC or Opus-in-WebM sidecars, and the stores
    /// of lossless tracks played as a stream (whole or not).
    SoundTracks,
    /// Sheets of frames for scrubbing videos in the grid (hover_strip.rs).
    VideoPreviews,
    /// Map pictures of the photo map (map_tiles.rs).
    Map,
}

impl CacheKind {
    fn folder(self) -> &'static str {
        match self {
            CacheKind::Thumbs => "thumbs",
            CacheKind::Videos => "video",
            CacheKind::Sounds => "audio",
            CacheKind::SoundTracks => "sound",
            CacheKind::VideoPreviews => "hover",
            CacheKind::Map => crate::map_tiles::FOLDER,
        }
    }
    fn exts(self) -> &'static [&'static str] {
        match self {
            // `jpg`: readable ones an older Lumen left, until they are encrypted.
            CacheKind::Thumbs | CacheKind::VideoPreviews => &[crate::sealed::EXT, "jpg"],
            CacheKind::Videos => &["mp4"],
            CacheKind::Sounds => &["flac"],
            CacheKind::SoundTracks => &crate::sound_cache::EXTS,
            CacheKind::Map => &[crate::map_tiles::EXT],
        }
    }
}

/// `%LOCALAPPDATA%\Lumen`, managed at setup.
pub struct DataDir(pub PathBuf);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheUsage {
    pub thumbs: u64,
    pub videos: u64,
    pub sounds: u64,
    pub sound_tracks: u64,
    pub video_previews: u64,
    pub map: u64,
}

/// Finished cache entries of `kind` in `dir` (conversions still being written, `*.part.*`, are
/// left out: they belong to a running job).
fn entries(dir: &Path, kind: CacheKind) -> Result<Vec<(PathBuf, u64)>, MediaError> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for item in rd {
        let item = item?;
        let path = item.path();
        let name = item.file_name().to_string_lossy().to_lowercase();
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
        if name.contains(".part.") || !ext.is_some_and(|e| kind.exts().contains(&e.as_str())) {
            continue;
        }
        let md = item.metadata()?;
        if md.is_file() {
            out.push((path, md.len()));
        }
    }
    Ok(out)
}

pub fn cache_usage_impl(data: &Path) -> Result<CacheUsage, MediaError> {
    let size = |k: CacheKind| -> Result<u64, MediaError> { Ok(entries(&data.join(k.folder()), k)?.iter().map(|e| e.1).sum()) };
    Ok(CacheUsage {
        thumbs: size(CacheKind::Thumbs)?,
        videos: size(CacheKind::Videos)?,
        sounds: size(CacheKind::Sounds)?,
        sound_tracks: size(CacheKind::SoundTracks)?,
        video_previews: size(CacheKind::VideoPreviews)?,
        map: size(CacheKind::Map)?,
    })
}

/// Deletes the finished entries of one cache (the folder stays). Files in use (a video playing
/// from the cache) are skipped and logged. Returns the bytes freed.
pub fn clear_cache_impl(data: &Path, kind: CacheKind) -> Result<u64, MediaError> {
    let mut freed = 0;
    let mut kept = 0;
    for (path, len) in entries(&data.join(kind.folder()), kind)? {
        match fs::remove_file(&path) {
            Ok(()) => freed += len,
            Err(e) => {
                kept += 1;
                eprintln!("lumen: could not remove cache file {}: {e}", path.display());
            }
        }
    }
    if kept > 0 {
        eprintln!("lumen: {kept} cache file(s) in use were kept");
    }
    Ok(freed)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutInfo {
    pub version: String,
    pub webview: Option<String>,
    pub windows: Option<String>,
    pub log_path: Option<String>,
    /// "8.1.1-essentials_build-www.gyan.dev", or None when FFmpeg is not found.
    pub ffmpeg: Option<String>,
    /// The film engine, or None when it is not installed.
    pub film_engine: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellSettings {
    pub startup: StartupMode,
}

#[tauri::command]
pub async fn get_shell_settings(app: AppHandle) -> Result<ShellSettings, MediaError> {
    blocking(&app, |_, st| Ok(ShellSettings { startup: startup_mode(&lock(&st.db))? })).await
}

#[tauri::command]
pub async fn set_startup_mode(app: AppHandle, mode: StartupMode) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_startup_mode_impl(&lock(&st.db), mode)).await
}

pub(crate) fn data_dir(app: &AppHandle) -> Result<PathBuf, MediaError> {
    use tauri::Manager;
    app.try_state::<DataDir>()
        .map(|d| d.0.clone())
        .ok_or_else(|| MediaError::Io("the data folder is not known yet".into()))
}

#[tauri::command]
pub async fn cache_usage(app: AppHandle) -> Result<CacheUsage, MediaError> {
    blocking(&app, |app, _| cache_usage_impl(&data_dir(app)?)).await
}

#[tauri::command]
pub async fn clear_cache(app: AppHandle, kind: CacheKind) -> Result<u64, MediaError> {
    blocking(&app, move |app, _| clear_cache_impl(&data_dir(app)?, kind)).await
}

#[tauri::command]
pub async fn about_info() -> Result<AboutInfo, MediaError> {
    tauri::async_runtime::spawn_blocking(|| AboutInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        webview: tauri::webview_version().map_err(|e| eprintln!("lumen: WebView2 version unknown: {e}")).ok(),
        windows: crate::logfile::os_build(),
        log_path: crate::logfile::log_path().map(|p| p.to_string_lossy().into_owned()),
        ffmpeg: ffmpeg_label(crate::ffmpeg::status()),
        film_engine: crate::film::ffi::version(),
    })
    .await
    .map_err(|e| MediaError::Io(format!("background task failed: {e}")))
}

/// What About says for FFmpeg: its version, "found" when it printed none, None when missing.
fn ffmpeg_label(st: crate::ffmpeg::FfmpegStatus) -> Option<String> {
    st.available.then(|| st.version.unwrap_or_else(|| "found (version unknown)".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_label_names_the_version() {
        use crate::ffmpeg::FfmpegStatus;
        assert_eq!(ffmpeg_label(FfmpegStatus { available: false, path: None, version: None }), None);
        assert_eq!(ffmpeg_label(FfmpegStatus { available: true, path: Some("f".into()), version: Some("8.1".into()) }).as_deref(), Some("8.1"));
        assert_eq!(
            ffmpeg_label(FfmpegStatus { available: true, path: Some("f".into()), version: None }).as_deref(),
            Some("found (version unknown)")
        );
    }

    #[test]
    fn startup_mode_defaults_to_last_folder_and_roundtrips() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(startup_mode(&db).unwrap(), StartupMode::LastFolder);
        set_startup_mode_impl(&db, StartupMode::StartScreen).unwrap();
        assert_eq!(startup_mode(&db).unwrap(), StartupMode::StartScreen);
        db.set_setting(SETTING_STARTUP, "bogus").unwrap();
        assert_eq!(startup_mode(&db).unwrap(), StartupMode::LastFolder);
        assert_eq!(serde_json::to_value(StartupMode::StartScreen).unwrap(), "startScreen");
    }

    #[test]
    fn usage_counts_finished_entries_and_clear_keeps_running_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("thumbs")).unwrap();
        fs::create_dir_all(d.join("video")).unwrap();
        fs::write(d.join("thumbs").join("a.sealed"), vec![0; 100]).unwrap();
        fs::write(d.join("thumbs").join("b.jpg"), vec![0; 50]).unwrap();
        fs::write(d.join("thumbs").join("notes.txt"), vec![0; 999]).unwrap();
        fs::write(d.join("video").join("x.mp4"), vec![0; 1000]).unwrap();
        fs::write(d.join("video").join("y.part.mp4"), vec![0; 7]).unwrap();
        fs::create_dir_all(d.join("sound")).unwrap();
        fs::write(d.join("sound").join("a-s1v1.flac"), vec![0; 5]).unwrap();
        fs::write(d.join("sound").join("b-s2v1.webm"), vec![0; 7]).unwrap();
        fs::write(d.join("sound").join("c-s1v1.2-0.part.webm"), vec![0; 3]).unwrap();
        fs::create_dir_all(d.join("hover")).unwrap();
        fs::write(d.join("hover").join("0123456789abcdefs1.sealed"), vec![0; 40]).unwrap();
        assert_eq!(cache_usage_impl(d).unwrap(), CacheUsage { thumbs: 150, videos: 1000, sounds: 0, sound_tracks: 12, video_previews: 40, map: 0 });
        assert_eq!(clear_cache_impl(d, CacheKind::Videos).unwrap(), 1000);
        assert!(d.join("video").join("y.part.mp4").exists(), "a running conversion keeps its file");
        assert!(d.join("video").is_dir());
        assert_eq!(clear_cache_impl(d, CacheKind::Thumbs).unwrap(), 150);
        assert!(d.join("thumbs").join("notes.txt").exists());
        assert_eq!(cache_usage_impl(d).unwrap(), CacheUsage { thumbs: 0, videos: 0, sounds: 0, sound_tracks: 12, video_previews: 40, map: 0 });
        assert_eq!(clear_cache_impl(d, CacheKind::VideoPreviews).unwrap(), 40);
        assert_eq!(serde_json::to_value(CacheKind::VideoPreviews).unwrap(), "videoPreviews");
        assert_eq!(clear_cache_impl(d, CacheKind::SoundTracks).unwrap(), 12);
        assert!(d.join("sound").join("c-s1v1.2-0.part.webm").exists());
    }

    #[test]
    fn missing_cache_folders_are_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(cache_usage_impl(dir.path()).unwrap(), CacheUsage { thumbs: 0, videos: 0, sounds: 0, sound_tracks: 0, video_previews: 0, map: 0 });
        assert_eq!(clear_cache_impl(dir.path(), CacheKind::Sounds).unwrap(), 0);
    }
}
