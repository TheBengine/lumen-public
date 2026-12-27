//! Subtitles from the speech in a film, for the page (see speech.rs).

use std::path::Path;
use std::sync::Once;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::addons;
use crate::commands::blocking;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::protocol::ProtocolState;
use crate::settings::DataDir;
use crate::speech::{save_srt, FilmKey, Lines, Speech, Whisper};
use crate::transcode::TranscodeError;

pub const EVENT_SPEECH: &str = "speech";

#[derive(Debug, Clone, Serialize)]
struct SpeechPayload<'a> {
    path: &'a str,
    stream: Option<u32>,
    #[serde(flatten)]
    lines: Lines,
}

fn length(path: &str) -> Result<f64, MediaError> {
    crate::ffmpeg::probe(Path::new(path))?.duration.filter(|d| d.is_finite() && *d > 0.0).ok_or_else(|| MediaError::Unsupported("the film's length is not known".into()))
}

/// Sound left behind by a Lumen that was ended while it listened.
fn clear_leftovers(dir: &Path) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for old in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(".part.wav")) {
            if let Err(e) = std::fs::remove_file(old.path()) {
                eprintln!("lumen: could not remove {}: {e}", old.path().display());
            }
        }
    });
}

/// Listens to the film from `at` on, then to what comes before; `speech` events bring all lines so
/// far. True when the whole film is done, false when it was stopped.
#[tauri::command]
pub async fn speech_listen(app: AppHandle, path: String, stream: Option<u32>, at: f64) -> Result<bool, MediaError> {
    blocking(&app, move |app, _| {
        check_allowed(&app.state::<ProtocolState>().allow, &path)?;
        let dir = addons::folder_of(&addons::SPEECH).ok_or_else(|| MediaError::NotFound("the add-on for subtitles from speech".into()))?;
        let temp = app.state::<DataDir>().0.join("speech");
        clear_leftovers(&temp);
        let (speech, film) = (app.state::<Speech>(), Path::new(&path));
        let (key, duration) = (FilmKey::of(film, stream)?, length(&path)?);
        let tell = |lines: Lines| {
            if let Err(e) = app.emit(EVENT_SPEECH, SpeechPayload { path: &path, stream, lines }) {
                eprintln!("lumen: could not emit {EVENT_SPEECH}: {e}");
            }
        };
        tell(speech.lines(&key, duration));
        match speech.listen(&Whisper { dir, temp }, film, key, duration, at, &tell) {
            Ok(()) => Ok(true),
            Err(TranscodeError::Cancelled) => Ok(false),
            Err(TranscodeError::Failed(e)) => {
                eprintln!("lumen: subtitles from speech, {path}: {e}");
                Err(e)
            }
        }
    })
    .await
}

/// The film is watched from `at` now: that part comes next.
#[tauri::command]
pub async fn speech_want(app: AppHandle, path: String, stream: Option<u32>, at: f64) -> Result<(), MediaError> {
    blocking(&app, move |app, _| {
        check_allowed(&app.state::<ProtocolState>().allow, &path)?;
        app.state::<Speech>().want(&FilmKey::of(Path::new(&path), stream)?, at);
        Ok(())
    })
    .await
}

/// Stops listening to this film; the lines so far are kept until Lumen closes.
#[tauri::command]
pub async fn speech_stop(app: AppHandle, path: String, stream: Option<u32>) -> Result<(), MediaError> {
    blocking(&app, move |app, _| {
        app.state::<Speech>().stop(&FilmKey::of(Path::new(&path), stream)?);
        Ok(())
    })
    .await
}

/// Saves the lines so far next to the film; answers with the file's name.
#[tauri::command]
pub async fn speech_save(app: AppHandle, path: String, stream: Option<u32>) -> Result<String, MediaError> {
    blocking(&app, move |app, _| {
        check_allowed(&app.state::<ProtocolState>().allow, &path)?;
        let film = Path::new(&path);
        let lines = app.state::<Speech>().lines(&FilmKey::of(film, stream)?, 0.0);
        if lines.lines.is_empty() {
            return Err(MediaError::NotFound("subtitles to save".into()));
        }
        let saved = save_srt(film, &lines)?;
        Ok(saved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
    })
    .await
}
