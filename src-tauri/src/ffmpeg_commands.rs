//! Tauri commands of the FFmpeg engine (see `ffmpeg`): thin wrappers around `*_impl` functions
//! that check the path against the allow list. All of them run on the blocking pool.

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::blocking;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::ffmpeg::{self, FfmpegStatus, MediaProbe};
use crate::protocol::{AllowList, ProtocolState};
use crate::sound_cache::{Prepared, SoundCache};
use crate::subtitle_store::SubtitleStore;

pub const EVENT_SOUND_PROGRESS: &str = "sound-progress";
pub const EVENT_SUBTITLES_PROGRESS: &str = "subtitles-progress";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundProgressPayload {
    pub path: String,
    pub stream: u32,
    /// 0–100.
    pub percent: u8,
}

pub fn media_probe_impl(allow: &AllowList, path: &str) -> Result<MediaProbe, MediaError> {
    check_allowed(allow, path)?;
    ffmpeg::probe(Path::new(path))
}

/// How the player gets a prepared sound track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundReady {
    /// The track plays as a WAV made on request (the `sound` route with `w=1`), from any moment at
    /// once; otherwise as its finished sidecar file.
    pub streamed: bool,
}

pub fn prepare_sound_impl(allow: &AllowList, sounds: &SoundCache, path: &str, stream: u32, progress: &dyn Fn(f32)) -> Result<SoundReady, MediaError> {
    check_allowed(allow, path)?;
    ffmpeg::require()?;
    let how = sounds.prepare(Path::new(path), stream, progress)?;
    Ok(SoundReady { streamed: how == Prepared::Stream })
}

pub fn cancel_sound_impl(allow: &AllowList, sounds: &SoundCache, path: &str) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    sounds.cancel(Path::new(path));
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitlesProgressPayload {
    pub path: String,
    /// 0–100.
    pub percent: u8,
}

pub fn embedded_subtitles_impl(allow: &AllowList, store: &SubtitleStore, path: &str, stream: u32, progress: &dyn Fn(f32)) -> Result<String, MediaError> {
    check_allowed(allow, path)?;
    ffmpeg::require()?;
    store.get(Path::new(path), stream, progress)
}

pub fn cancel_subtitles_impl(allow: &AllowList, store: &SubtitleStore, path: &str) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    store.cancel(Path::new(path));
    Ok(())
}

/// Calls `emit` with 0–100 whenever the whole percent changes.
fn percent_steps(emit: impl Fn(u8)) -> impl Fn(f32) {
    let last = AtomicU8::new(u8::MAX);
    move |fraction: f32| {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
        if last.swap(percent, Ordering::Relaxed) != percent {
            emit(percent);
        }
    }
}

/// Whether FFmpeg was found (next to Lumen, on PATH or in winget's folder), where, and its version.
#[tauri::command]
pub async fn ffmpeg_status(app: AppHandle) -> Result<FfmpegStatus, MediaError> {
    blocking(&app, |_, _| Ok(ffmpeg::status())).await
}

/// Everything FFmpeg can tell about a media file: codecs, HDR, Atmos, all tracks and chapters.
#[tauri::command]
pub async fn media_probe(app: AppHandle, path: String) -> Result<MediaProbe, MediaError> {
    blocking(&app, move |_, st| media_probe_impl(&st.allow, &path)).await
}

/// Makes sound track `stream` (absolute stream index) of `path` playable through the `sound`
/// route, keeping every channel. A lossy track is decoded into a cached sidecar first (sends
/// `sound-progress`, returns when the file exists); a lossless one is ready at once.
#[tauri::command]
pub async fn prepare_sound(app: AppHandle, path: String, stream: u32) -> Result<SoundReady, MediaError> {
    blocking(&app, move |app, st| {
        let sounds = app.state::<ProtocolState>().sounds.clone();
        let progress = percent_steps(|percent| {
            if let Err(e) = app.emit(EVENT_SOUND_PROGRESS, SoundProgressPayload { path: path.clone(), stream, percent }) {
                eprintln!("lumen: could not emit {EVENT_SOUND_PROGRESS}: {e}");
            }
        });
        prepare_sound_impl(&st.allow, &sounds, &path, stream, &progress)
    })
    .await
}

/// Stops a decode of any sound track of `path` (the viewer moved on).
#[tauri::command]
pub async fn cancel_sound(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |app, st| cancel_sound_impl(&st.allow, &app.state::<ProtocolState>().sounds, &path)).await
}

/// The text subtitle track `stream` (absolute stream index) of `path` as WebVTT. Reading a file's
/// subtitles reads the whole file (all its text tracks at once); sends `subtitles-progress`.
#[tauri::command]
pub async fn embedded_subtitles(app: AppHandle, path: String, stream: u32) -> Result<String, MediaError> {
    blocking(&app, move |app, st| {
        let progress = percent_steps(|percent| {
            if let Err(e) = app.emit(EVENT_SUBTITLES_PROGRESS, SubtitlesProgressPayload { path: path.clone(), percent }) {
                eprintln!("lumen: could not emit {EVENT_SUBTITLES_PROGRESS}: {e}");
            }
        });
        embedded_subtitles_impl(&st.allow, &app.state::<SubtitleStore>(), &path, stream, &progress)
    })
    .await
}

/// Stops reading the subtitles of `path` (the viewer moved on).
#[tauri::command]
pub async fn cancel_subtitles(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |app, st| cancel_subtitles_impl(&st.allow, &app.state::<SubtitleStore>(), &path)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_outside_the_open_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let sounds = SoundCache::new(dir.path().join("sound"));
        let subs = SubtitleStore::new(dir.path().join("subtitles"));
        let outside = other.path().join("movie.mkv");
        std::fs::write(&outside, b"x").unwrap();
        let p = outside.to_string_lossy().into_owned();
        assert!(matches!(media_probe_impl(&allow, &p), Err(MediaError::AccessDenied(_))));
        assert!(matches!(prepare_sound_impl(&allow, &sounds, &p, 1, &|_| {}), Err(MediaError::AccessDenied(_))));
        assert!(matches!(cancel_sound_impl(&allow, &sounds, &p), Err(MediaError::AccessDenied(_))));
        assert!(matches!(embedded_subtitles_impl(&allow, &subs, &p, 2, &|_| {}), Err(MediaError::AccessDenied(_))));
        assert!(matches!(cancel_subtitles_impl(&allow, &subs, &p), Err(MediaError::AccessDenied(_))));
        let inside = dir.path().join("missing.mkv").to_string_lossy().into_owned();
        assert!(cancel_sound_impl(&allow, &sounds, &inside).is_ok());
        assert!(cancel_subtitles_impl(&allow, &subs, &inside).is_ok());
        if ffmpeg::tools().is_some() {
            assert!(matches!(media_probe_impl(&allow, &inside), Err(MediaError::NotFound(_))));
            assert!(matches!(prepare_sound_impl(&allow, &sounds, &inside, 1, &|_| {}), Err(MediaError::NotFound(_))));
        } else {
            eprintln!("skipped: ffmpeg not found");
        }
    }

    #[test]
    fn progress_is_sent_once_per_percent() {
        let sent = std::sync::Mutex::new(Vec::new());
        let progress = percent_steps(|p| sent.lock().unwrap().push(p));
        for f in [0.0, 0.001, 0.5, 0.504, 1.0, 1.0] {
            progress(f);
        }
        assert_eq!(*sent.lock().unwrap(), vec![0, 50, 100]);
    }

    #[test]
    fn prepare_says_how_the_track_is_played() {
        assert_eq!(serde_json::to_value(SoundReady { streamed: true }).unwrap(), serde_json::json!({ "streamed": true }));
        if ffmpeg::tools().is_none() {
            eprintln!("skipped: ffmpeg not found");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let (sounds, _decoder, film) = crate::sound_cache::tests::streaming(dir.path(), std::time::Duration::ZERO);
        let p = film.to_string_lossy().into_owned();
        // A lossless track (the fake's stream 5) is a stream; a lossy one a file decoded first.
        assert_eq!(prepare_sound_impl(&allow, &sounds, &p, 5, &|_| {}), Ok(SoundReady { streamed: true }));
        assert_eq!(prepare_sound_impl(&allow, &sounds, &p, 2, &|_| {}), Ok(SoundReady { streamed: false }));
        cancel_sound_impl(&allow, &sounds, &p).unwrap();
    }

    #[test]
    fn progress_payload_is_camel_case() {
        let v = serde_json::to_value(SoundProgressPayload { path: "a".into(), stream: 2, percent: 50 }).unwrap();
        assert_eq!(v, serde_json::json!({ "path": "a", "stream": 2, "percent": 50 }));
        let s = serde_json::to_value(FfmpegStatus { available: false, path: None, version: None }).unwrap();
        assert_eq!(s, serde_json::json!({ "available": false, "path": null, "version": null }));
    }
}
