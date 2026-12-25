//! Tauri commands for the video editor: what a video allows, key frames, and saving an edited
//! video. One video (or sound) is saved at a time.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::commands::{blocking, lock};
use crate::db::Db;
use crate::edit::recipe::Recipe;
use crate::edit::output::{io_error, move_no_replace, numbered, set_attributes, target_path, validate_subfolder, STALE_TEMP_AGE};
use crate::edit_commands::{check_allowed, get_edit_settings_impl};
use crate::error::MediaError;
use crate::fileops::recycle::{has_recycle_bin, recycle_all};
use crate::protocol::AllowList;
use crate::transcode::TranscodeError;
use crate::video_cut::KeyDirection;
use crate::video_edit::{export, EditProbe, ExportReport, VideoEdit};

pub const EVENT_VIDEO_EXPORT_PROGRESS: &str = "video-export-progress";
/// How many times a copy's name is picked again when another writer took it meanwhile.
const NAME_ATTEMPTS: usize = 5;
/// Partial exports are hidden files named `.<stem>.lumen-part.<ext>`: only these are left out of
/// the grid and swept.
const PART_TAG: &str = ".lumen-part";
/// A finished replacement waiting for the original's name is `<stem>.lumen-new.<ext>`: a normal,
/// visible file that is never swept, since it may be the only copy of the edit (the same name the
/// image editor leaves when its final move fails).
const NEW_TAG: &str = ".lumen-new";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoExportProgress {
    pub path: String,
    /// 0–100.
    pub percent: u8,
    /// Seconds left, once there is enough to tell.
    pub eta_s: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoExportOutcome {
    pub output: String,
    /// The result took the original's place (its name, with `.mp4`).
    pub replaced: bool,
    /// The video's sound could not be converted, so the saved video is silent.
    pub sound_left_out: bool,
    /// Asked for without re-encoding, but re-encoded: a cut-out piece had no key frame in it.
    pub reencoded: bool,
}

/// The cancel flag of the export running now.
pub(crate) static RUNNING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// The right to run the one export at a time. Dropping it frees it, also when the export panics.
pub(crate) struct ExportClaim {
    cancel: Arc<AtomicBool>,
}

impl ExportClaim {
    pub(crate) fn take() -> Result<ExportClaim, MediaError> {
        let mut running = lock(&RUNNING);
        if running.is_some() {
            return Err(MediaError::InUse("another video or sound is being saved".to_string()));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *running = Some(cancel.clone());
        Ok(ExportClaim { cancel })
    }

    pub(crate) fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }
}

impl Drop for ExportClaim {
    fn drop(&mut self) {
        let mut running = lock(&RUNNING);
        if running.as_ref().is_some_and(|c| Arc::ptr_eq(c, &self.cancel)) {
            *running = None;
        }
    }
}

pub(crate) type Run<'a> = &'a dyn Fn(&Path, &Path) -> Result<(), TranscodeError>;
/// The exporter for [`export_video_impl`]: writes `target` from `source` and says what happened.
pub(crate) type VideoRun<'a> = &'a dyn Fn(&Path, &Path) -> Result<ExportReport, TranscodeError>;

pub(crate) fn finish(result: Result<(), TranscodeError>) -> Result<(), MediaError> {
    match result {
        Ok(()) => Ok(()),
        Err(TranscodeError::Cancelled) => Err(MediaError::Io("cancelled".to_string())),
        Err(TranscodeError::Failed(e)) => Err(e),
    }
}

fn remove_part(part: &Path) {
    match std::fs::remove_file(part) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("lumen: could not remove {}: {e}", part.display()),
    }
}

fn unhide(path: &Path) {
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    match set_attributes(path, FILE_ATTRIBUTE_NORMAL) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("lumen: could not unhide {}: {e}", path.display()),
    }
}

/// Whether a file name is one of Lumen's partial exports (`.clip.lumen-part.mp4`): an export still
/// being written, or left by a crash. The grid leaves them out, and old ones are swept when the
/// next video is saved to that folder. Recovery files (`clip.lumen-new.mp4`) are not partial.
pub fn is_partial_export(name: &str) -> bool {
    name.starts_with('.') && name.to_ascii_lowercase().contains(&format!("{PART_TAG}."))
}

/// Removes partial exports in `dir` last written more than `max_age` ago (left by a crash, a power
/// cut or a closed Lumen) and returns them. Errors are logged.
pub(crate) fn sweep_partial_exports(dir: &Path, max_age: Duration) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("lumen: could not look for partial exports in {}: {e}", dir.display());
            return Vec::new();
        }
    };
    let now = SystemTime::now();
    let mut removed = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                eprintln!("lumen: could not list {}: {e}", dir.display());
                continue;
            }
        };
        if !is_partial_export(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        let old = match entry.metadata().and_then(|m| Ok((m.is_file(), m.modified()?))) {
            Ok((true, modified)) => now.duration_since(modified).is_ok_and(|age| age > max_age),
            Ok(_) => false,
            Err(e) => {
                eprintln!("lumen: could not read {}: {e}", path.display());
                false
            }
        };
        if !old {
            continue;
        }
        unhide(&path);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                eprintln!("lumen: removed partial export {}", path.display());
                removed.push(path);
            }
            Err(e) => eprintln!("lumen: could not remove partial export {}: {e}", path.display()),
        }
    }
    removed
}

/// `.<stem>.lumen-part.<ext>` (a hidden name) next to where the result will live. A stale one from
/// a crash is removed, and so are other old partial exports in that folder.
fn part_path(dir: &Path, source: &Path, ext: &str) -> Result<PathBuf, MediaError> {
    sweep_partial_exports(dir, STALE_TEMP_AGE);
    let mut stem = std::ffi::OsString::from(".");
    stem.push(source.file_stem().unwrap_or_default());
    stem.push(PART_TAG);
    let part = dir.join(numbered(&stem, 1, ext));
    unhide(&part);
    match std::fs::remove_file(&part) {
        Ok(()) => Ok(part),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(part),
        Err(e) => Err(io_error(e, "replace", &part)),
    }
}

/// Saves the edited file as a new `<name>.<ext>` in `<source folder>\<subfolder>`; never overwrites.
pub(crate) fn save_copy(source: &Path, subfolder: &str, ext: &str, run: Run) -> Result<PathBuf, MediaError> {
    let dir = source.parent().unwrap_or_else(|| Path::new("")).join(subfolder);
    std::fs::create_dir_all(&dir).map_err(|e| io_error(e, "create folder", &dir))?;
    let part = part_path(&dir, source, ext)?;
    finish(run(source, &part))?;
    // The writer may have hidden the partial file; the saved copy is a normal one.
    unhide(&part);
    for _ in 0..NAME_ATTEMPTS {
        let target = target_path(source, subfolder, ext);
        match move_no_replace(&part, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                remove_part(&part);
                return Err(io_error(e, "save", &target));
            }
        }
    }
    remove_part(&part);
    Err(MediaError::Io(format!("could not find a free name in {}", dir.display())))
}

/// Moves the finished `part` to a free visible `<stem>.lumen-new.<ext>` in `dir`, so the edit is
/// never under a name that is swept once the original is in the Recycle Bin.
fn stage_new(dir: &Path, source: &Path, part: &Path, ext: &str) -> Result<PathBuf, MediaError> {
    let mut stem = source.file_stem().unwrap_or_default().to_os_string();
    stem.push(NEW_TAG);
    for n in 1..=NAME_ATTEMPTS as u32 {
        let staged = dir.join(numbered(&stem, n, ext));
        match move_no_replace(part, &staged) {
            Ok(()) => return Ok(staged),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(e, "save", &staged)),
        }
    }
    Err(MediaError::Io(format!("could not find a free name in {}", dir.display())))
}

/// Puts the edited file in the original's place (as `<name>.<ext>`). The new file is written in
/// full first and named `<name>.lumen-new.<ext>`, then the original goes to the Recycle Bin, then
/// the new file takes the name.
pub(crate) fn save_in_place(source: &Path, ext: &str, run: Run) -> Result<PathBuf, MediaError> {
    if !has_recycle_bin(source) {
        return Err(MediaError::Unsupported(
            "this drive has no Recycle Bin to keep the original in; save a copy instead".to_string(),
        ));
    }
    let target = source.with_extension(ext);
    let same_name = target.as_os_str().to_string_lossy().to_lowercase() == source.as_os_str().to_string_lossy().to_lowercase();
    if !same_name && std::fs::symlink_metadata(&target).is_ok() {
        return Err(MediaError::Unsupported(format!(
            "{} already exists; save a copy instead",
            target.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    let dir = source.parent().unwrap_or_else(|| Path::new(""));
    let part = part_path(dir, source, ext)?;
    finish(run(source, &part))?;
    unhide(&part);
    let staged = match stage_new(dir, source, &part, ext) {
        Ok(p) => p,
        Err(e) => {
            remove_part(&part);
            return Err(e);
        }
    };
    if let Err(e) = recycle_all(&[source.to_path_buf()]) {
        // The original is still in place, so the staged copy is not needed.
        remove_part(&staged);
        return Err(e);
    }
    move_no_replace(&staged, &target).map_err(|e| {
        MediaError::Io(format!(
            "the original is in the Recycle Bin and the edited file is saved as {}: {e}",
            staged.display()
        ))
    })?;
    Ok(target)
}

pub(crate) fn export_video_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    path: &str,
    edit: &VideoEdit,
    replace: bool,
    video_run: VideoRun,
) -> Result<VideoExportOutcome, MediaError> {
    check_allowed(allow, path)?;
    edit.validate()?;
    if edit.is_unchanged() {
        return Err(MediaError::Unsupported("there is nothing to save: the video is unchanged".to_string()));
    }
    let report = Cell::new(ExportReport::default());
    let run: Run = &|s, t| video_run(s, t).map(|r| report.set(r));
    let source = Path::new(path);
    // A GIF is always a new file next to the video, never in its place.
    let gif = edit.gif.is_some();
    let replace = replace && !gif;
    let ext = if gif { "gif" } else { "mp4" };
    let output = if replace {
        let target = save_in_place(source, ext, run)?;
        // Ratings and tags follow a changed name (clip.avi -> clip.mp4).
        let new = target.to_string_lossy().into_owned();
        if new != path {
            if let Err(e) = lock(db).path_changed(path, &new) {
                eprintln!("lumen: could not move the rating of {path} to {new}: {e}");
            }
        }
        target
    } else {
        let subfolder = validate_subfolder(&get_edit_settings_impl(db)?.output_subfolder)?;
        save_copy(source, &subfolder, ext, run)?
    };
    Ok(VideoExportOutcome {
        output: output.to_string_lossy().into_owned(),
        replaced: replace,
        sound_left_out: report.get().sound_left_out,
        reencoded: report.get().reencoded,
    })
}

/// Estimates the time left from how far the export got and how long that took, smoothed so the
/// number does not jump: the rate is averaged over the last few seconds.
#[derive(Debug)]
pub(crate) struct Eta {
    /// (elapsed seconds, fraction done) samples, oldest first, at most `window` seconds apart.
    samples: std::collections::VecDeque<(f64, f64)>,
    window: f64,
}

impl Eta {
    pub(crate) fn new(window: f64) -> Eta {
        Eta { samples: std::collections::VecDeque::new(), window }
    }

    /// Records progress `fraction` at `elapsed` seconds; returns the seconds left, once the export
    /// has run for a second and moved.
    pub(crate) fn update(&mut self, elapsed: f64, fraction: f64) -> Option<f64> {
        self.samples.push_back((elapsed, fraction));
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| elapsed - t > self.window) {
            self.samples.pop_front();
        }
        let (t_old, f_old) = *self.samples.front()?;
        let (dt, df) = (elapsed - t_old, fraction - f_old);
        if elapsed < 1.0 || dt <= 0.0 || df <= 0.0 {
            return None;
        }
        Some(((1.0 - fraction).max(0.0) * dt / df).max(0.0))
    }
}

/// Saves the video at `path` with `edit` applied: a copy in the edit subfolder, or (with
/// `replace`) in the original's place. Sends `video-export-progress` while it works.
#[tauri::command]
pub async fn export_video(app: AppHandle, path: String, edit: VideoEdit, replace: bool) -> Result<VideoExportOutcome, MediaError> {
    blocking(&app, move |app, st| {
        let claim = ExportClaim::take()?;
        let last = AtomicU8::new(u8::MAX);
        let started = std::time::Instant::now();
        let eta = Mutex::new(Eta::new(5.0));
        let progress = |fraction: f32| {
            let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
            if last.swap(percent, Ordering::Relaxed) == percent {
                return;
            }
            let eta_s = lock(&eta).update(started.elapsed().as_secs_f64(), fraction as f64).map(|s| s as f32);
            if let Err(e) = app.emit(EVENT_VIDEO_EXPORT_PROGRESS, VideoExportProgress { path: path.clone(), percent, eta_s }) {
                eprintln!("lumen: could not emit video export progress: {e}");
            }
        };
        let threads = crate::edit::available_threads();
        let run = |source: &Path, target: &Path| export(source, target, &edit, threads, claim.cancel_flag(), &progress);
        export_video_impl(&st.allow, &st.db, &path, &edit, replace, &run)
    })
    .await
}

/// Stops the video export that is running, if any.
#[tauri::command]
pub async fn cancel_video_export() -> Result<(), MediaError> {
    if let Some(cancel) = lock(&RUNNING).as_ref() {
        cancel.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// What the video editor needs to know about a video: frame rate, HDR, whether the sound can be
/// kept and whether a trim can be saved without re-encoding.
#[tauri::command]
pub async fn video_edit_probe(app: AppHandle, path: String) -> Result<EditProbe, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        crate::video_edit::probe(Path::new(&path))
    })
    .await
}

fn key_direction(dir: i8) -> Result<KeyDirection, MediaError> {
    match dir {
        -1 => Ok(KeyDirection::Before),
        0 => Ok(KeyDirection::AtOrBefore),
        1 => Ok(KeyDirection::After),
        _ => Err(MediaError::Unsupported(format!("key frame direction {dir}"))),
    }
}

/// A key frame near `seconds`: `dir` -1 is the one before, 0 the one at or before (where a lossless
/// cut starts), 1 the one after. `None` when there is none that way.
#[tauri::command]
pub async fn video_keyframe(app: AppHandle, path: String, seconds: f64, dir: i8) -> Result<Option<f64>, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let dir = key_direction(dir)?;
        if !seconds.is_finite() {
            return Err(MediaError::Unsupported("the time is not valid".to_string()));
        }
        crate::video_cut::keyframe(Path::new(&path), seconds, dir)
    })
    .await
}

/// Saves the frame shown `seconds` into the video at `path`, with `recipe` applied at full size, as
/// a PNG in the Screenshots subfolder next to it (`<name> <label>.png`). Resolves to its path.
#[tauri::command]
pub async fn save_video_frame(app: AppHandle, path: String, seconds: f64, recipe: Recipe, label: String) -> Result<String, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let frame = crate::video_edit::grab_frame(Path::new(&path), seconds, &recipe, crate::edit::available_threads())?;
        let png = encode_png(&frame)?;
        crate::file_commands::save_screenshot_impl(&st.allow, &path, &label, &png)
    })
    .await
}

/// Timeline strips kept in memory (a strip is about 30 KB).
const STRIP_CACHE: usize = 16;
static STRIPS: Mutex<std::collections::VecDeque<(String, Vec<u8>)>> = Mutex::new(std::collections::VecDeque::new());
/// Number of the newest strip request: an older one still decoding stops.
static STRIP_NEWEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The video editor's timeline thumbnails: `count` frames of the video at `path`, each filling a
/// `tile_w` x `tile_h` tile, side by side in one JPEG (raw bytes). Remembered per file version.
#[tauri::command]
pub async fn video_strip(app: AppHandle, path: String, count: u32, tile_w: u32, tile_h: u32) -> Result<tauri::ipc::Response, MediaError> {
    let request = STRIP_NEWEST.fetch_add(1, Ordering::Relaxed) + 1;
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let p = Path::new(&path);
        let md = std::fs::metadata(p)?;
        let key = format!("{}|{count}|{tile_w}x{tile_h}", crate::thumbs::cache_key(p, md.len(), crate::scan::modified_ms(&md)));
        if let Some((_, bytes)) = lock(&STRIPS).iter().find(|(k, _)| *k == key) {
            return Ok(tauri::ipc::Response::new(bytes.clone()));
        }
        let overtaken = || STRIP_NEWEST.load(Ordering::Relaxed) != request;
        let img = crate::video_strip::strip(p, count, tile_w, tile_h, &overtaken)?;
        let bytes = crate::video_strip::jpeg(&img)?;
        let mut cache = lock(&STRIPS);
        cache.push_front((key, bytes.clone()));
        cache.truncate(STRIP_CACHE);
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
}

fn encode_png(img: &image::RgbaImage) -> Result<Vec<u8>, MediaError> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(&mut out, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Adaptive)
        .write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .map_err(|e| MediaError::Io(format!("encode PNG: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn frames_are_saved_as_png() {
        let png = encode_png(&image::RgbaImage::new(4, 2)).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
        let back = image::load_from_memory(&png).unwrap();
        assert_eq!((back.width(), back.height()), (4, 2));
    }

    fn muted() -> VideoEdit {
        VideoEdit { mute: true, ..VideoEdit::default() }
    }

    fn setup() -> (tempfile::TempDir, AllowList, Mutex<Db>, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let src = dir.path().join("clip.avi");
        fs::write(&src, b"original").unwrap();
        (dir, allow, Mutex::new(Db::open_in_memory().unwrap()), src)
    }

    fn fake(source: &Path, target: &Path) -> Result<ExportReport, TranscodeError> {
        assert!(source.exists(), "the source must still be there while exporting");
        let name = target.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with('.') && is_partial_export(&name), "{name}");
        fs::write(target, b"edited").unwrap();
        crate::video_edit::hide(target);
        Ok(ExportReport::default())
    }

    fn hidden(p: &Path) -> bool {
        use std::os::windows::fs::MetadataExt;
        fs::metadata(p).unwrap().file_attributes() & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN.0 != 0
    }

    #[test]
    fn copy_goes_to_the_subfolder_and_never_overwrites() {
        let (dir, allow, db, src) = setup();
        let path = src.to_string_lossy().into_owned();
        let first = export_video_impl(&allow, &db, &path, &muted(), false, &fake).unwrap();
        let second = export_video_impl(&allow, &db, &path, &muted(), false, &fake).unwrap();
        assert_eq!(Path::new(&first.output), dir.path().join("Redigeret").join("clip.mp4"));
        assert_eq!(Path::new(&second.output), dir.path().join("Redigeret").join("clip (2).mp4"));
        assert!(!first.replaced && !first.sound_left_out);
        assert!(!hidden(Path::new(&first.output)), "the saved copy is a normal file");
        assert_eq!(fs::read(&src).unwrap(), b"original");
        // No part files left behind.
        assert_eq!(fs::read_dir(dir.path().join("Redigeret")).unwrap().count(), 2);
    }

    #[test]
    fn the_report_reaches_the_outcome() {
        let (_dir, allow, db, src) = setup();
        let silent = |s: &Path, t: &Path| fake(s, t).map(|_| ExportReport { sound_left_out: true, ..ExportReport::default() });
        let out = export_video_impl(&allow, &db, &src.to_string_lossy(), &muted(), false, &silent).unwrap();
        assert!(out.sound_left_out);
    }

    #[test]
    fn replace_takes_the_originals_name_as_mp4() {
        let (dir, allow, db, src) = setup();
        let path = src.to_string_lossy().into_owned();
        let out = export_video_impl(&allow, &db, &path, &muted(), true, &fake).unwrap();
        assert!(out.replaced);
        assert_eq!(Path::new(&out.output), dir.path().join("clip.mp4"));
        assert!(!src.exists());
        assert_eq!(fs::read(dir.path().join("clip.mp4")).unwrap(), b"edited");
        assert!(!hidden(&dir.path().join("clip.mp4")));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn replace_never_removes_an_old_recovery_file() {
        let (dir, allow, db, src) = setup();
        // Left a day ago by a replace whose final move failed: the only copy of that edit.
        let recovery = dir.path().join("photo.lumen-new.jpg");
        fs::write(&recovery, b"edited photo").unwrap();
        let day_ago = SystemTime::now() - Duration::from_secs(24 * 3600);
        fs::File::options().write(true).open(&recovery).unwrap().set_modified(day_ago).unwrap();
        let path = src.to_string_lossy().into_owned();
        export_video_impl(&allow, &db, &path, &muted(), true, &fake).unwrap();
        assert_eq!(fs::read(&recovery).unwrap(), b"edited photo");
        assert_eq!(fs::read(dir.path().join("clip.mp4")).unwrap(), b"edited");
    }

    #[test]
    fn the_staged_replacement_is_visible_and_takes_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("clip.avi");
        let part = dir.path().join(".clip.lumen-part.mp4");
        fs::write(&part, b"edited").unwrap();
        crate::video_edit::hide(&part);
        unhide(&part);
        fs::write(dir.path().join("clip.lumen-new.mp4"), b"older recovery").unwrap();
        let staged = stage_new(dir.path(), &src, &part, "mp4").unwrap();
        assert_eq!(staged, dir.path().join("clip.lumen-new (2).mp4"));
        assert!(!part.exists() && !hidden(&staged));
        assert!(!is_partial_export(&staged.file_name().unwrap().to_string_lossy()));
        assert_eq!(fs::read(dir.path().join("clip.lumen-new.mp4")).unwrap(), b"older recovery");
    }

    #[test]
    fn replace_refuses_when_the_mp4_name_is_taken() {
        let (dir, allow, db, src) = setup();
        fs::write(dir.path().join("clip.mp4"), b"other").unwrap();
        let path = src.to_string_lossy().into_owned();
        let e = export_video_impl(&allow, &db, &path, &muted(), true, &fake).unwrap_err();
        assert!(matches!(e, MediaError::Unsupported(_)), "{e:?}");
        assert_eq!(fs::read(&src).unwrap(), b"original");
        assert_eq!(fs::read(dir.path().join("clip.mp4")).unwrap(), b"other");
    }

    #[test]
    fn failure_cancel_and_bad_input_change_nothing() {
        let (dir, allow, db, src) = setup();
        let path = src.to_string_lossy().into_owned();
        let failing = |_: &Path, target: &Path| {
            fs::write(target, b"half").unwrap();
            fs::remove_file(target).unwrap(); // `export` removes its partial file itself
            Err(TranscodeError::Cancelled)
        };
        for replace in [false, true] {
            let e = export_video_impl(&allow, &db, &path, &muted(), replace, &failing).unwrap_err();
            assert_eq!(e, MediaError::Io("cancelled".into()));
        }
        let unchanged = VideoEdit::default();
        assert!(matches!(export_video_impl(&allow, &db, &path, &unchanged, false, &fake), Err(MediaError::Unsupported(_))));
        let outside = "C:\\Windows\\x.mp4";
        assert!(matches!(export_video_impl(&allow, &db, outside, &muted(), false, &fake), Err(MediaError::AccessDenied(_))));
        assert_eq!(fs::read(&src).unwrap(), b"original");
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(left.iter().all(|n| n == "clip.avi" || n == "Redigeret"), "{left:?}");
    }

    #[test]
    fn partial_exports_are_recognised_and_old_ones_swept() {
        assert!(is_partial_export(".clip.lumen-part.mp4"));
        assert!(is_partial_export(".Clip.LUMEN-PART.m4a"));
        assert!(!is_partial_export("clip.mp4"));
        assert!(!is_partial_export("lumen-part.mp4"));
        // Recovery files the error messages point to stay visible and are never swept.
        assert!(!is_partial_export("photo.lumen-new.jpg"));
        assert!(!is_partial_export("clip.lumen-new.mp4"));
        assert!(!is_partial_export(".clip.lumen-new.mp4"));
        assert!(!is_partial_export("clip.lumen-part.mp4"));
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join(".a.lumen-part.mp4");
        let fresh = dir.path().join(".b.lumen-part.mp4");
        let recovery = dir.path().join("photo.lumen-new.jpg");
        let recovery_video = dir.path().join("clip.lumen-new.mp4");
        let other = dir.path().join("c.mp4");
        for p in [&old, &fresh, &recovery, &recovery_video, &other] {
            fs::write(p, b"x").unwrap();
        }
        crate::video_edit::hide(&old);
        let long_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        for p in [&old, &recovery, &recovery_video, &other] {
            fs::File::options().write(true).open(p).unwrap().set_modified(long_ago).unwrap();
        }
        assert_eq!(sweep_partial_exports(dir.path(), STALE_TEMP_AGE), vec![old.clone()]);
        assert!(!old.exists() && fresh.exists() && other.exists());
        assert!(recovery.exists() && recovery_video.exists());
        assert!(sweep_partial_exports(&dir.path().join("missing"), STALE_TEMP_AGE).is_empty());
    }

    #[test]
    fn the_export_claim_is_freed_even_after_a_panic() {
        // Serialised with the other users of RUNNING in this test binary.
        let first = ExportClaim::take().unwrap();
        assert!(matches!(ExportClaim::take(), Err(MediaError::InUse(_))));
        drop(first);
        let r = std::panic::catch_unwind(|| {
            let _claim = ExportClaim::take().unwrap();
            panic!("a bad file");
        });
        assert!(r.is_err());
        let again = ExportClaim::take().expect("a panic must not keep the claim");
        again.cancel_flag().store(true, Ordering::Relaxed);
        drop(again);
        assert!(lock(&RUNNING).is_none());
    }

    #[test]
    fn eta_comes_from_the_recent_rate() {
        let mut eta = Eta::new(5.0);
        assert_eq!(eta.update(0.5, 0.05), None); // too early
        let left = eta.update(2.0, 0.2).unwrap();
        // 0.15 in 1.5 s since the first sample: 0.8 left takes 8 s.
        assert!((left - 8.0).abs() < 1e-9, "{left}");
        // Old samples drop out of the window: only the recent (faster) rate counts.
        eta.update(10.0, 0.5);
        let left = eta.update(11.0, 0.7).unwrap();
        assert!((left - 1.5).abs() < 1e-9, "{left}");
        assert_eq!(Eta::new(5.0).update(3.0, 0.0), None);
        assert!(key_direction(2).is_err());
        assert_eq!(key_direction(0).unwrap(), KeyDirection::AtOrBefore);
    }
}
