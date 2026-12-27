//! Skipping a series' intro. The intro is the sound an episode shares with the episode next to it,
//! so Lumen needs no list of series and nothing about what has been watched. Nothing is written to
//! disk: the prints of the last few episodes are kept in memory until Lumen closes.
//!
//! Off until turned on in the settings, because finding it reads the first minutes of two or more
//! episodes.

pub mod episodes;
pub mod print;

use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lru::LruCache;
use tauri::AppHandle;

use crate::cloud::path_online_only;
use crate::commands::{blocking, lock};
use crate::db::Db;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::scan::modified_ms;
use crate::transcode::TranscodeError;
use print::{Print, Span};

/// "true" turns it on; off when unset.
pub const SETTING_SKIP_INTRO: &str = "player.skip_intro";
/// Episodes an episode is compared with before giving up.
const TRIES: usize = 3;
const KEPT: usize = 8;

type Key = (PathBuf, u64, i64);
static PRINTS: Mutex<Option<LruCache<Key, Arc<Print>>>> = Mutex::new(None);
/// The newest request; older ones stop.
static NEWEST: AtomicU64 = AtomicU64::new(0);

fn sound_args(path: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-t", &print::SEARCH_SECONDS.to_string(), "-i"].map(OsString::from).into();
    args.push(path.into());
    args.extend(["-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "1", "-ar", &print::RATE.to_string(), "-f", "f32le", "-"].map(OsString::from));
    args
}

fn print_of(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Arc<Print>, TranscodeError> {
    let md = std::fs::metadata(path).map_err(|e| TranscodeError::Failed(e.into()))?;
    let key = (path.to_path_buf(), md.len(), modified_ms(&md));
    let new = || LruCache::new(NonZeroUsize::new(KEPT).expect("not zero"));
    if let Some(p) = lock(&PRINTS).get_or_insert_with(new).get(&key) {
        return Ok(p.clone());
    }
    let bytes = crate::ffmpeg::capture(&sound_args(path), cancelled)?;
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let made = Arc::new(print::fingerprint(&samples));
    lock(&PRINTS).get_or_insert_with(new).put(key, made.clone());
    Ok(made)
}

/// The intro of the episode at `path`, or `None`: not an episode, nobody to compare it with, or
/// nothing in common. Online-only cloud files are never downloaded for this.
pub fn find(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Option<Span>, TranscodeError> {
    if path_online_only(path) {
        return Ok(None);
    }
    let others = episodes::beside(path).map_err(TranscodeError::Failed)?;
    let mut own = None;
    for other in others.iter().filter(|o| !path_online_only(o)).take(TRIES) {
        let mine = match &own {
            Some(p) => Arc::clone(p),
            None => own.insert(print_of(path, cancelled)?).clone(),
        };
        let theirs = match print_of(other, cancelled) {
            Ok(p) => p,
            Err(TranscodeError::Cancelled) => return Err(TranscodeError::Cancelled),
            // One unreadable episode does not stop the others from being tried.
            Err(TranscodeError::Failed(e)) => {
                eprintln!("lumen: no intro comparison with {}: {e}", other.display());
                continue;
            }
        };
        if let Some(span) = print::shared(&mine, &theirs) {
            return Ok(Some(span));
        }
    }
    Ok(None)
}

pub(crate) fn enabled(db: &Mutex<Db>) -> Result<bool, MediaError> {
    Ok(match lock(db).get_setting(SETTING_SKIP_INTRO)?.as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => {
            eprintln!("lumen: ignoring unreadable setting {SETTING_SKIP_INTRO} ({other})");
            false
        }
    })
}

/// Resolves to `null` as well when the setting is off, or a newer call or `cancel_intro` stopped it.
#[tauri::command]
pub async fn find_intro(app: AppHandle, path: String) -> Result<Option<Span>, MediaError> {
    let request = NEWEST.fetch_add(1, Ordering::AcqRel) + 1;
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        if !enabled(&st.db)? {
            return Ok(None);
        }
        match find(Path::new(&path), &|| NEWEST.load(Ordering::Acquire) != request) {
            Ok(span) => Ok(span),
            Err(TranscodeError::Cancelled) => Ok(None),
            Err(TranscodeError::Failed(e)) => Err(e),
        }
    })
    .await
}

/// The film was left: nobody waits for its intro.
#[tauri::command]
pub fn cancel_intro() {
    NEWEST.fetch_add(1, Ordering::AcqRel);
}

#[tauri::command]
pub async fn get_skip_intro(app: AppHandle) -> Result<bool, MediaError> {
    blocking(&app, |_, st| enabled(&st.db)).await
}

#[tauri::command]
pub async fn set_skip_intro(app: AppHandle, on: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| lock(&st.db).set_setting(SETTING_SKIP_INTRO, if on { "true" } else { "false" })).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_off_until_turned_on() {
        let db = Mutex::new(Db::open_in_memory().unwrap());
        assert!(!enabled(&db).unwrap());
        lock(&db).set_setting(SETTING_SKIP_INTRO, "true").unwrap();
        assert!(enabled(&db).unwrap());
        lock(&db).set_setting(SETTING_SKIP_INTRO, "maybe").unwrap();
        assert!(!enabled(&db).unwrap());
    }

    fn wav(path: &Path, samples: &[f32]) {
        let data: Vec<u8> = samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend((36 + data.len() as u32).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
        b.extend([print::RATE, print::RATE * 2].iter().flat_map(|v| v.to_le_bytes()));
        b.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        std::fs::write(path, b).unwrap();
    }

    /// Through ffmpeg, which tells the kind of file from its content, not its name.
    #[test]
    fn finds_the_intro_from_the_files_of_a_season() {
        if crate::ffmpeg::tools().is_none() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        use print::tests::music;
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        let intro = music(1, 20.0);
        wav(&at("Show S01E01.mkv"), &[music(2, 5.0), intro.clone(), music(3, 6.0)].concat());
        wav(&at("Show S01E02.mkv"), &[music(4, 9.0), intro, music(5, 4.0)].concat());
        std::fs::write(at("Show S01E03.mkv"), b"not a video").unwrap();
        wav(&at("Holiday.mkv"), &music(6, 20.0));
        let go = |n: &str| find(&at(n), &|| false).ok().flatten();
        let one = go("Show S01E01.mkv").expect("an intro");
        assert!((one.start - 5.0).abs() < 0.5 && (one.end - 25.0).abs() < 0.5, "{one:?}");
        // The broken third episode is passed over.
        let two = go("Show S01E02.mkv").expect("an intro");
        assert!((two.start - 9.0).abs() < 0.5 && (two.end - 29.0).abs() < 0.5, "{two:?}");
        assert_eq!(go("Holiday.mkv"), None);
    }
}
