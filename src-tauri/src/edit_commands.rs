//! Tauri commands for image editing: recipes, settings and the export queue. Like `commands`,
//! every command does its blocking work on the blocking pool; the logic lives in plain `*_impl`
//! functions over the state parts so it can be tested without Tauri.

use crate::commands::{blocking, lock, AppState};
use crate::db::{CopyStamp, Db, EditRecord};
use crate::edit::auto::{auto_from_pixels, AutoAdjust};
use crate::edit::histogram::{histogram_for, proxy, Histogram};
use crate::edit::metadata::MetadataMode;
use crate::edit::presets::{self, Preset};
use crate::edit::encode::{default_format, default_quality, OutputFormat};
use crate::edit::export::{header_size, ExportEvent, ExportItem, ExportOutcome};
use crate::edit::output::{sweep_stale_temps, validate_subfolder, STALE_TEMP_AGE};
use crate::edit::recipe::Recipe;
use crate::edit::source::{content_ext, is_animated, name_ext, webp_flags};
use crate::error::MediaError;
use crate::protocol::AllowList;
use crate::scan;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter};

pub const EVENT_EXPORT_PROGRESS: &str = "export-progress";
pub const EVENT_EXPORT_FINISHED: &str = "export-finished";

const SETTING_OUTPUT_SUBFOLDER: &str = "edit.output_subfolder";
const SETTING_REPLACE_ORIGINAL: &str = "edit.replace_original";
const SETTING_MAX_EDGE: &str = "edit.max_edge";
const SETTING_METADATA: &str = "edit.metadata";
const DEFAULT_OUTPUT_SUBFOLDER: &str = "Redigeret";
/// EXIF lives in the APP segments at the start of a JPEG; no more than this is read to find it.
const EXIF_HEAD_BYTES: usize = 256 * 1024;
/// First read of a JPEG head (most EXIF blocks end well within it).
const EXIF_FIRST_READ: usize = 64 * 1024;
pub const ANIMATED_MESSAGE: &str = "Animated images can't be edited yet";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditInfo {
    /// Oriented (as displayed) size of the source.
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub default_format: OutputFormat,
    pub default_quality: u8,
    pub source_ext: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditsResult {
    pub records: HashMap<String, EditRecord>,
    pub reset: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSettings {
    pub output_subfolder: String,
    /// Saving replaces the original (which goes to the Recycle Bin) instead of making a copy.
    #[serde(default)]
    pub replace_original: bool,
    /// Saved images are scaled down to this longer side (`None`: original size).
    #[serde(default)]
    pub max_edge: Option<u32>,
    /// What of the source's metadata saved images keep.
    #[serde(default)]
    pub metadata: MetadataMode,
}

/// The stored spelling of a metadata mode (as the frontend spells it).
fn metadata_name(m: MetadataMode) -> &'static str {
    match m {
        MetadataMode::Keep => "keep",
        MetadataMode::NoLocation => "noLocation",
        MetadataMode::None => "none",
    }
}

fn metadata_of(name: &str) -> MetadataMode {
    match name {
        "noLocation" => MetadataMode::NoLocation,
        "none" => MetadataMode::None,
        _ => MetadataMode::Keep,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProgressPayload {
    pub job: u64,
    pub path: String,
    pub done: usize,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ExportOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<MediaError>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFinishedPayload {
    pub job: u64,
    pub cancelled: bool,
}

pub(crate) fn check_allowed(allow: &AllowList, path: &str) -> Result<(), MediaError> {
    if allow.is_allowed(Path::new(path)) {
        Ok(())
    } else {
        Err(MediaError::AccessDenied(format!("{path} is outside the open folder")))
    }
}

/// (size, modified_ms) of a file as it is on disk now.
fn stat(path: &str) -> Result<(u64, i64), MediaError> {
    let md = std::fs::metadata(path)?;
    Ok((md.len(), scan::modified_ms(&md)))
}

/// End of a JPEG's leading APPn/COM segments within `head` (where the EXIF can be), or the
/// number of bytes still needed to see the end of the segment that runs past it.
fn app_segments_end(head: &[u8]) -> Result<usize, usize> {
    let mut i = 2; // after SOI
    while i + 4 <= head.len() {
        if head[i] != 0xFF {
            return Ok(i);
        }
        let marker = head[i + 1];
        if marker == 0xFF {
            i += 1; // fill byte
            continue;
        }
        let app_or_com = (0xE0..=0xEF).contains(&marker) || marker == 0xFE;
        if !app_or_com {
            return Ok(i);
        }
        let len = u16::from_be_bytes([head[i + 2], head[i + 3]]) as usize;
        let end = i + 2 + len;
        if end > head.len() {
            return Err(end);
        }
        i = end;
    }
    // The next marker is not in `head` yet.
    Err(i + 4)
}

/// EXIF orientation of a JPEG (1 for everything else: other codecs apply it themselves). Reads
/// only the APP segments at the head of the file, at most [`EXIF_HEAD_BYTES`].
fn jpeg_orientation(path: &Path) -> u32 {
    let read = || -> std::io::Result<Vec<u8>> {
        let f = std::fs::File::open(path)?;
        let mut head = Vec::with_capacity(EXIF_FIRST_READ);
        let mut f = f.take(EXIF_HEAD_BYTES as u64);
        (&mut f).take(EXIF_FIRST_READ as u64).read_to_end(&mut head)?;
        loop {
            match app_segments_end(&head) {
                Ok(end) => {
                    head.truncate(end);
                    return Ok(head);
                }
                Err(need) if need > head.len() && head.len() < EXIF_HEAD_BYTES => {
                    let before = head.len();
                    (&mut f).take((need - before) as u64).read_to_end(&mut head)?;
                    if head.len() == before {
                        return Ok(head); // the file ends inside the segment
                    }
                }
                Err(_) => return Ok(head),
            }
        }
    };
    match read() {
        Ok(head) => crate::decode::exif_orientation(&head),
        Err(e) => {
            eprintln!("lumen: could not read EXIF of {}: {e}", path.display());
            1
        }
    }
}

pub(crate) fn edit_info_impl(allow: &AllowList, path: &str) -> Result<EditInfo, MediaError> {
    check_allowed(allow, path)?;
    let p = Path::new(path);
    // What the file is by content (a WebP named .jpg is a WebP), as the decoders see it.
    let kind = content_ext(p);
    let mut format = default_format(&kind)
        .ok_or_else(|| MediaError::Unsupported(format!("{} files can't be edited", name_ext(p))))?;
    if format == OutputFormat::Webp && webp_flags(p).is_ok_and(|f| f.lossless) {
        format = OutputFormat::WebpLossless;
    }
    let animated = is_animated(p)?;
    let (mut width, mut height) = header_size(p)
        .ok_or_else(|| MediaError::Decode(format!("could not read the image size of {path}")))?;
    if kind == "jpg" && (5..=8).contains(&jpeg_orientation(p)) {
        std::mem::swap(&mut width, &mut height);
    }
    Ok(EditInfo {
        width,
        height,
        animated,
        default_format: format,
        default_quality: default_quality(format),
        source_ext: kind,
    })
}

/// Auto light and white balance for the image at `path`, from its proxy (a small decode).
pub(crate) fn auto_adjust_impl(allow: &AllowList, path: &str) -> Result<AutoAdjust, MediaError> {
    check_allowed(allow, path)?;
    Ok(auto_from_pixels(&*proxy(Path::new(path))?))
}

/// The straighten that levels the image at `path` under `recipe`'s flips, from its proxy; None
/// when no horizon or upright stands out.
pub(crate) fn auto_straighten_impl(allow: &AllowList, path: &str, recipe: &Recipe) -> Result<Option<f64>, MediaError> {
    check_allowed(allow, path)?;
    let lean = crate::edit::straighten::lean(&*proxy(Path::new(path))?);
    Ok(lean.map(|l| crate::edit::straighten::straighten_for(l, recipe.flip_h, recipe.flip_v)))
}

/// The histogram of the image at `path` edited by `recipe` (rendered on its proxy).
pub(crate) fn edit_histogram_impl(allow: &AllowList, path: &str, recipe: &Recipe) -> Result<Histogram, MediaError> {
    check_allowed(allow, path)?;
    histogram_for(&*proxy(Path::new(path))?, recipe, 2)
}

/// One answer of [`edit_infos_impl`]: exactly one of `info` / `error`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditInfoResult {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<EditInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<MediaError>,
}

/// [`edit_info_impl`] for many paths at once, on up to `threads` scoped threads; answers in the
/// order of `paths`. One unreadable file only fails its own answer.
pub(crate) fn edit_infos_impl(allow: &AllowList, paths: &[String], threads: usize) -> Vec<EditInfoResult> {
    let one = |path: &String| {
        let (info, error) = match edit_info_impl(allow, path) {
            Ok(i) => (Some(i), None),
            Err(e) => (None, Some(e)),
        };
        EditInfoResult { path: path.clone(), info, error }
    };
    if paths.is_empty() {
        return Vec::new();
    }
    let per = paths.len().div_ceil(threads.max(1)).max(1);
    if per >= paths.len() {
        return paths.iter().map(one).collect();
    }
    std::thread::scope(|s| {
        let parts: Vec<_> = paths.chunks(per).map(|c| s.spawn(move || c.iter().map(one).collect::<Vec<_>>())).collect();
        parts
            .into_iter()
            .zip(paths.chunks(per))
            .flat_map(|(h, chunk)| {
                h.join().unwrap_or_else(|_| {
                    eprintln!("lumen: reading image sizes panicked");
                    chunk
                        .iter()
                        .map(|p| EditInfoResult {
                            path: p.clone(),
                            info: None,
                            error: Some(MediaError::Decode(format!("reading {p} panicked"))),
                        })
                        .collect()
                })
            })
            .collect()
    })
}

pub(crate) fn get_edits_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    paths: &[String],
) -> Result<EditsResult, MediaError> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        check_allowed(allow, path)?;
        match stat(path) {
            Ok((size, modified)) => files.push((path.clone(), size, modified)),
            // A file deleted since the request has nothing to look up; the folder watcher reports it.
            Err(MediaError::NotFound(_)) => {}
            // One unreadable file must not hide the stored edits of the others: it is left out
            // (no record, no reset) and its own edit_info reports the problem in the editor.
            Err(e) => eprintln!("lumen: could not stat {path} while loading stored edits: {e}"),
        }
    }
    let (records, reset) = lock(db).get_edits(&files)?;
    Ok(EditsResult { records, reset })
}

pub(crate) fn save_edit_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    path: &str,
    recipe: &Recipe,
) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    recipe.validate()?;
    let (size, modified) = stat(path)?;
    lock(db).save_edit(path, size, modified, recipe)
}

pub(crate) fn clear_edit_impl(allow: &AllowList, db: &Mutex<Db>, path: &str) -> Result<(), MediaError> {
    check_allowed(allow, path)?;
    lock(db).clear_edit(path)
}

pub(crate) fn get_edit_settings_impl(db: &Mutex<Db>) -> Result<EditSettings, MediaError> {
    let db = lock(db);
    let stored = db.get_setting(SETTING_OUTPUT_SUBFOLDER)?;
    Ok(EditSettings {
        output_subfolder: stored.unwrap_or_else(|| DEFAULT_OUTPUT_SUBFOLDER.to_string()),
        replace_original: db.get_setting(SETTING_REPLACE_ORIGINAL)?.as_deref() == Some("1"),
        max_edge: db.get_setting(SETTING_MAX_EDGE)?.and_then(|v| v.parse().ok()).filter(|&e: &u32| e > 0),
        metadata: db.get_setting(SETTING_METADATA)?.as_deref().map(metadata_of).unwrap_or_default(),
    })
}

pub(crate) fn set_edit_settings_impl(db: &Mutex<Db>, settings: &EditSettings) -> Result<(), MediaError> {
    let name = validate_subfolder(&settings.output_subfolder)?;
    let db = lock(db);
    db.set_setting(SETTING_OUTPUT_SUBFOLDER, &name)?;
    db.set_setting(SETTING_REPLACE_ORIGINAL, if settings.replace_original { "1" } else { "0" })?;
    db.set_setting(SETTING_MAX_EDGE, &settings.max_edge.map(|e| e.to_string()).unwrap_or_default())?;
    db.set_setting(SETTING_METADATA, metadata_name(settings.metadata))
}

/// Rejects the whole batch (nothing starts) on the first disallowed path, animated image or bad
/// recipe. A file that cannot be read here (deleted meanwhile, locked by a sync client) does not
/// stop the batch: its own save fails with its own message and the others are saved.
pub(crate) fn validate_export_items(allow: &AllowList, items: &[ExportItem]) -> Result<(), MediaError> {
    for item in items {
        check_allowed(allow, &item.path)?;
        if is_animated(Path::new(&item.path)).unwrap_or(false) {
            return Err(MediaError::Unsupported(ANIMATED_MESSAGE.to_string()));
        }
        item.recipe.validate()?;
    }
    Ok(())
}

/// For each copy-saving item, the copy Lumen saved of it last time, when the source is still the
/// file it was saved from, the copy is still exactly what Lumen wrote (same size and modified
/// time) and it sits in this subfolder next to the source: the new save replaces it (the old one
/// goes to the Recycle Bin) instead of adding `name (2)`.
pub(crate) fn previous_copies(db: &Mutex<Db>, items: &mut [ExportItem], subfolder: &str) -> Result<(), MediaError> {
    // The files are looked at without the database lock held (a slow or network folder with
    // hundreds of items would otherwise hold up every other database command meanwhile).
    let mut found = Vec::new();
    for (i, item) in items.iter_mut().enumerate().filter(|(_, i)| !i.replace) {
        item.previous_copy = None;
        match stat(&item.path) {
            Ok(source) => found.push((i, source)),
            // The save itself reports the unreadable source; it just replaces nothing.
            Err(e) => eprintln!("lumen: could not stat {} to find its earlier copy: {e}", item.path),
        }
    }
    let mut copies = Vec::new();
    {
        let db = lock(db);
        for (i, source) in found {
            if let Some(copy) = db.saved_copy(&items[i].path, source)? {
                copies.push((i, copy));
            }
        }
    }
    for (i, (saved, size, mtime)) in copies {
        let item = &mut items[i];
        let saved = PathBuf::from(saved);
        let Some(dir) = Path::new(&item.path).parent().map(|p| p.join(subfolder)) else { continue };
        let same_dir = saved.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()));
        let untouched = std::fs::metadata(&saved).is_ok_and(|md| md.is_file() && md.len() == size && crate::scan::modified_ms(&md) == mtime);
        if same_dir && untouched {
            item.previous_copy = Some(saved);
        }
    }
    Ok(())
}

/// Removes temp files a crash left in the output subfolder of each source folder of `items`.
pub(crate) fn sweep_output_folders(items: &[ExportItem], subfolder: &str) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut removed = Vec::new();
    for item in items {
        let Some(parent) = Path::new(&item.path).parent() else { continue };
        let dir = parent.join(subfolder);
        if seen.insert(dir.to_string_lossy().to_lowercase()) {
            removed.extend(sweep_stale_temps(&dir, STALE_TEMP_AGE));
        }
    }
    removed
}

pub(crate) fn progress_payload(
    job: u64,
    path: String,
    done: usize,
    total: usize,
    result: Result<ExportOutcome, MediaError>,
) -> ExportProgressPayload {
    let (outcome, error) = match result {
        Ok(o) => (Some(o), None),
        Err(e) => (None, Some(e)),
    };
    ExportProgressPayload { job, path, done, total, outcome, error }
}

/// Records a finished save. A replaced original already has the edit in it: its recipe is done
/// with, and when the result has a new name (`photo.heic` -> `photo.jpg`) ratings and tags move
/// to it.
pub(crate) fn record_outcome(db: &Mutex<Db>, path: &str, outcome: &ExportOutcome) -> Result<(), MediaError> {
    let db = lock(db);
    if !outcome.replaced {
        let written = match (stat(path), stat(&outcome.output)) {
            (Ok(source), Ok(copy)) => Some(CopyStamp { source, copy }),
            (Err(e), _) => {
                eprintln!("lumen: could not read the source {path} of the saved copy: {e}");
                None
            }
            (_, Err(e)) => {
                eprintln!("lumen: could not read the saved copy {}: {e}", outcome.output);
                None
            }
        };
        return db.mark_saved_copy(path, &outcome.output, written);
    }
    db.clear_edit(path)?;
    db.forget_saved_copy(path)?;
    if outcome.output != path {
        db.path_changed(path, &outcome.output)?;
    }
    Ok(())
}

/// Runs on an export worker thread.
fn forward_export_event(app: &AppHandle, ev: ExportEvent) {
    let res = match ev {
        ExportEvent::Progress { job, path, done, total, result } => {
            if let Ok(outcome) = &result {
                match tauri::Manager::try_state::<AppState>(app) {
                    Some(st) => {
                        if let Err(e) = record_outcome(&st.db, &path, outcome) {
                            eprintln!("lumen: could not record the save of {path}: {e}");
                        }
                    }
                    None => eprintln!("lumen: application state missing while recording {path}"),
                }
            }
            app.emit(EVENT_EXPORT_PROGRESS, progress_payload(job, path, done, total, result))
        }
        ExportEvent::Finished { job, cancelled } => {
            app.emit(EVENT_EXPORT_FINISHED, ExportFinishedPayload { job, cancelled })
        }
    };
    if let Err(e) = res {
        eprintln!("lumen: could not emit export event: {e}");
    }
}

#[tauri::command]
pub async fn edit_info(app: AppHandle, path: String) -> Result<EditInfo, MediaError> {
    blocking(&app, move |_, st| edit_info_impl(&st.allow, &path)).await
}

#[tauri::command]
pub async fn edit_infos(app: AppHandle, paths: Vec<String>) -> Result<Vec<EditInfoResult>, MediaError> {
    blocking(&app, move |_, st| Ok(edit_infos_impl(&st.allow, &paths, crate::edit::available_threads()))).await
}

#[tauri::command]
pub async fn auto_adjust(app: AppHandle, path: String) -> Result<AutoAdjust, MediaError> {
    blocking(&app, move |_, st| auto_adjust_impl(&st.allow, &path)).await
}

#[tauri::command]
pub async fn auto_straighten(app: AppHandle, path: String, recipe: Recipe) -> Result<Option<f64>, MediaError> {
    blocking(&app, move |_, st| auto_straighten_impl(&st.allow, &path, &recipe)).await
}

#[tauri::command]
pub async fn list_presets(app: AppHandle) -> Result<Vec<Preset>, MediaError> {
    blocking(&app, move |_, st| presets::list(&lock(&st.db))).await
}

#[tauri::command]
pub async fn save_preset(app: AppHandle, name: String, recipe: Recipe) -> Result<Preset, MediaError> {
    blocking(&app, move |_, st| presets::save(&lock(&st.db), &name, &recipe)).await
}

#[tauri::command]
pub async fn delete_preset(app: AppHandle, name: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| presets::delete(&lock(&st.db), &name)).await
}

#[tauri::command]
pub async fn edit_histogram(app: AppHandle, path: String, recipe: Recipe) -> Result<Histogram, MediaError> {
    blocking(&app, move |_, st| edit_histogram_impl(&st.allow, &path, &recipe)).await
}

#[tauri::command]
pub async fn get_edits(app: AppHandle, paths: Vec<String>) -> Result<EditsResult, MediaError> {
    blocking(&app, move |_, st| get_edits_impl(&st.allow, &st.db, &paths)).await
}

#[tauri::command]
pub async fn save_edit(app: AppHandle, path: String, recipe: Recipe) -> Result<(), MediaError> {
    blocking(&app, move |_, st| save_edit_impl(&st.allow, &st.db, &path, &recipe)).await
}

#[tauri::command]
pub async fn clear_edit(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| clear_edit_impl(&st.allow, &st.db, &path)).await
}

#[tauri::command]
pub async fn get_edit_settings(app: AppHandle) -> Result<EditSettings, MediaError> {
    blocking(&app, |_, st| get_edit_settings_impl(&st.db)).await
}

#[tauri::command]
pub async fn set_edit_settings(app: AppHandle, settings: EditSettings) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_edit_settings_impl(&st.db, &settings)).await
}

#[tauri::command]
pub async fn export_edits(app: AppHandle, items: Vec<ExportItem>) -> Result<u64, MediaError> {
    blocking(&app, move |app, st| {
        validate_export_items(&st.allow, &items)?;
        let subfolder = get_edit_settings_impl(&st.db)?.output_subfolder;
        sweep_output_folders(&items, &subfolder);
        let mut items = items;
        previous_copies(&st.db, &mut items, &subfolder)?;
        let handle = app.clone();
        Ok(st.export.start(items, subfolder, move |ev| forward_export_event(&handle, ev)))
    })
    .await
}

#[tauri::command]
pub async fn cancel_export(app: AppHandle, job: u64) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        st.export.cancel(job);
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn db() -> Mutex<Db> {
        Mutex::new(Db::open_in_memory().unwrap())
    }

    fn tilted() -> Recipe {
        Recipe { straighten: 90.0, ..Recipe::default() }
    }

    fn rotated() -> Recipe {
        Recipe { rotate: 90, ..Recipe::default() }
    }

    #[test]
    fn edit_commands_reject_paths_outside_allow_list() {
        let allow = AllowList::new();
        let db = db();
        let outside = "C:\\Windows\\x.jpg".to_string();
        let denied = |e: MediaError| matches!(e, MediaError::AccessDenied(_));
        assert!(denied(edit_info_impl(&allow, &outside).unwrap_err()));
        assert!(denied(get_edits_impl(&allow, &db, std::slice::from_ref(&outside)).unwrap_err()));
        assert!(denied(save_edit_impl(&allow, &db, &outside, &rotated()).unwrap_err()));
        assert!(denied(clear_edit_impl(&allow, &db, &outside).unwrap_err()));
        assert!(denied(auto_adjust_impl(&allow, &outside).unwrap_err()));
        assert!(denied(edit_histogram_impl(&allow, &outside, &Recipe::default()).unwrap_err()));
        assert!(denied(auto_straighten_impl(&allow, &outside, &Recipe::default()).unwrap_err()));
        let item = ExportItem { path: outside, recipe: rotated(), format: None, quality: None, replace: false, max_edge: None, metadata: Default::default(), previous_copy: None };
        assert!(denied(validate_export_items(&allow, &[item]).unwrap_err()));
    }

    #[test]
    fn save_edit_rejects_invalid_recipe() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let path = file.to_string_lossy().into_owned();
        assert!(matches!(
            save_edit_impl(&allow, &db(), &path, &tilted()),
            Err(MediaError::Unsupported(_))
        ));
        let item = ExportItem { path, recipe: tilted(), format: None, quality: None, replace: false, max_edge: None, metadata: Default::default(), previous_copy: None };
        assert!(matches!(validate_export_items(&allow, &[item]), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn set_edit_settings_validates() {
        let db = db();
        assert_eq!(get_edit_settings_impl(&db).unwrap().output_subfolder, "Redigeret");
        let settings = |name: &str, replace_original| EditSettings { output_subfolder: name.into(), replace_original, max_edge: None, metadata: MetadataMode::Keep };
        assert!(set_edit_settings_impl(&db, &settings("a/b", true)).is_err());
        assert_eq!(get_edit_settings_impl(&db).unwrap(), settings("Redigeret", false));
        set_edit_settings_impl(&db, &settings("Edits", true)).unwrap();
        assert_eq!(get_edit_settings_impl(&db).unwrap(), settings("Edits", true));
        set_edit_settings_impl(&db, &EditSettings { max_edge: Some(1920), ..settings("Edits", true) }).unwrap();
        assert_eq!(get_edit_settings_impl(&db).unwrap().max_edge, Some(1920));
        for m in [MetadataMode::NoLocation, MetadataMode::None, MetadataMode::Keep] {
            set_edit_settings_impl(&db, &EditSettings { metadata: m, ..settings("Edits", true) }).unwrap();
            assert_eq!(get_edit_settings_impl(&db).unwrap().metadata, m);
        }
        assert_eq!(serde_json::to_value(MetadataMode::NoLocation).unwrap(), "noLocation");
        // An older frontend payload without the field means "copy".
        let old: EditSettings = serde_json::from_str(r#"{"outputSubfolder":"Edits"}"#).unwrap();
        assert!(!old.replace_original);
        assert_eq!(old.metadata, MetadataMode::Keep);
    }

    #[test]
    fn save_and_get_edits_roundtrip_and_reset_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let db = db();
        let path = file.to_string_lossy().into_owned();
        save_edit_impl(&allow, &db, &path, &rotated()).unwrap();
        let r = get_edits_impl(&allow, &db, std::slice::from_ref(&path)).unwrap();
        assert_eq!(r.records[&path].recipe, rotated());
        assert!(r.reset.is_empty());
        fs::write(&file, b"changed").unwrap();
        let r = get_edits_impl(&allow, &db, std::slice::from_ref(&path)).unwrap();
        assert!(r.records.is_empty());
        assert_eq!(r.reset, vec![path]);
    }

    #[test]
    fn previous_copy_only_while_untouched_and_in_this_subfolder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([9, 9, 9, 255])).save(&file).unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let db = db();
        let path = file.to_string_lossy().into_owned();
        save_edit_impl(&allow, &db, &path, &rotated()).unwrap();
        let mk = || ExportItem { path: path.clone(), recipe: rotated(), format: None, quality: None, replace: false, max_edge: None, metadata: Default::default(), previous_copy: None };
        let out = crate::edit::export::export_one(&mk(), "R").unwrap();
        record_outcome(&db, &path, &out).unwrap();

        let mut items = vec![mk(), ExportItem { replace: true, ..mk() }];
        previous_copies(&db, &mut items, "R").unwrap();
        assert_eq!(items[0].previous_copy.as_deref(), Some(Path::new(&out.output)));
        assert_eq!(items[1].previous_copy, None, "replacing the original never uses it");
        // Another subfolder: not this copy.
        let mut other = vec![mk()];
        previous_copies(&db, &mut other, "Other").unwrap();
        assert_eq!(other[0].previous_copy, None);
        // Changed by someone else since: kept, a new copy is made.
        fs::write(&out.output, b"edited elsewhere").unwrap();
        let mut items = vec![mk()];
        previous_copies(&db, &mut items, "R").unwrap();
        assert_eq!(items[0].previous_copy, None);
        // Never taken from the frontend.
        let sent: ExportItem = serde_json::from_str(&format!(r#"{{"path":"a","recipe":{{}},"format":null,"quality":null,"previousCopy":{:?}}}"#, out.output)).unwrap();
        assert_eq!(sent.previous_copy, None);
    }

    #[test]
    fn saving_again_without_edits_or_after_a_reset_replaces_the_earlier_copy() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        image::RgbaImage::from_pixel(64, 64, image::Rgba([9, 9, 9, 255])).save(&file).unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let db = db();
        let path = file.to_string_lossy().into_owned();
        let save = |recipe: Recipe| {
            let mut items = vec![ExportItem { path: path.clone(), recipe, format: None, quality: None, replace: false, max_edge: Some(32), metadata: Default::default(), previous_copy: None }];
            previous_copies(&db, &mut items, "R").unwrap();
            let out = crate::edit::export::export_one(&items[0], "R").unwrap();
            record_outcome(&db, &path, &out).unwrap();
            out.output
        };
        // A resize-only save of an unedited image (no recipe row), twice: one copy.
        let first = save(Recipe::default());
        assert_eq!(save(Recipe::default()), first);
        // Edited and saved, reset (the recipe row goes), edited and saved again: still that copy.
        save_edit_impl(&allow, &db, &path, &rotated()).unwrap();
        assert_eq!(save(rotated()), first);
        save_edit_impl(&allow, &db, &path, &Recipe::default()).unwrap();
        save_edit_impl(&allow, &db, &path, &rotated()).unwrap();
        assert_eq!(save(rotated()), first);
        let copies = fs::read_dir(dir.path().join("R")).unwrap().filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == "png")).count();
        assert_eq!(copies, 1);
    }

    #[test]
    fn earlier_copy_follows_a_rename_and_is_not_taken_by_a_new_file_of_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let png = |p: &Path, edge: u32| image::RgbaImage::from_pixel(edge, edge, image::Rgba([9, 9, 9, 255])).save(p).unwrap();
        let (a, b) = (dir.path().join("a.png"), dir.path().join("b.png"));
        png(&a, 16);
        let db = db();
        let item = |p: &Path| ExportItem { path: p.to_string_lossy().into_owned(), recipe: rotated(), format: None, quality: None, replace: false, max_edge: None, metadata: Default::default(), previous_copy: None };
        let save = |p: &Path| {
            let mut items = vec![item(p)];
            previous_copies(&db, &mut items, "R").unwrap();
            let found = items[0].previous_copy.clone();
            let out = crate::edit::export::export_one(&items[0], "R").unwrap();
            record_outcome(&db, &items[0].path, &out).unwrap();
            (found, out.output)
        };
        let (_, first) = save(&a);
        // Renamed a.png -> b.png (F2): b.png's next save replaces that copy.
        fs::rename(&a, &b).unwrap();
        lock(&db).path_changed(&a.to_string_lossy(), &b.to_string_lossy()).unwrap();
        let (found, again) = save(&b);
        assert_eq!(found.as_deref(), Some(Path::new(&first)));
        assert_eq!(again, first);
        let kept = fs::read(&first).unwrap();
        // A new, different a.png (a camera reusing the name): its save makes its own copy and
        // leaves b.png's alone.
        png(&a, 24);
        let (found, other) = save(&a);
        assert_eq!(found, None);
        assert_ne!(other, first);
        assert_eq!(fs::read(&first).unwrap(), kept);
        // b.png replaced in place by a different picture: its earlier copy is no longer its own.
        png(&b, 40);
        let mut items = vec![item(&b)];
        previous_copies(&db, &mut items, "R").unwrap();
        assert_eq!(items[0].previous_copy, None);
    }

    #[test]
    fn get_edits_skips_a_file_whose_stat_fails() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let db = db();
        let good = file.to_string_lossy().into_owned();
        save_edit_impl(&allow, &db, &good, &rotated()).unwrap();
        // Inside the open folder, but `?` makes the stat fail with something other than NotFound.
        let bad = dir.path().join("b?.jpg").to_string_lossy().into_owned();
        assert!(!matches!(stat(&bad), Ok(_) | Err(MediaError::NotFound(_))), "{:?}", stat(&bad));
        let r = get_edits_impl(&allow, &db, &[bad, good.clone()]).unwrap();
        assert_eq!(r.records[&good].recipe, rotated());
        assert_eq!(r.records.len(), 1);
        assert!(r.reset.is_empty());
    }

    #[test]
    fn export_start_sweeps_stale_temps_of_each_source_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("Redigeret");
        fs::create_dir(&out).unwrap();
        let stale = out.join(".a.jpg.lumen-tmp");
        let f = fs::File::create(&stale).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200)).unwrap();
        drop(f);
        let item = |n: &str| ExportItem {
            path: dir.path().join(n).to_string_lossy().into_owned(),
            recipe: rotated(),
            format: None,
            quality: None,
            replace: false,
            max_edge: None,
            metadata: Default::default(),
            previous_copy: None,
        };
        assert_eq!(sweep_output_folders(&[item("a.jpg"), item("b.jpg")], "Redigeret"), vec![stale.clone()]);
        assert!(!stale.exists());
    }

    #[test]
    fn export_rejects_animated_gif() {
        use image::{codecs::gif::GifEncoder, Frame, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.gif");
        let mut enc = GifEncoder::new(fs::File::create(&file).unwrap());
        for _ in 0..2 {
            enc.encode_frame(Frame::new(RgbaImage::new(2, 2))).unwrap();
        }
        drop(enc);
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let path = file.to_string_lossy().into_owned();
        let item = ExportItem { path: path.clone(), recipe: rotated(), format: None, quality: None, replace: false, max_edge: None, metadata: Default::default(), previous_copy: None };
        match validate_export_items(&allow, &[item]) {
            Err(MediaError::Unsupported(m)) => assert_eq!(m, ANIMATED_MESSAGE),
            other => panic!("{other:?}"),
        }
        assert!(edit_info_impl(&allow, &path).unwrap().animated);
    }

    #[test]
    fn edit_info_swaps_dimensions_for_rotated_orientations() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        image::RgbaImage::new(30, 10).save(&file).unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let info = edit_info_impl(&allow, &file.to_string_lossy()).unwrap();
        assert_eq!((info.width, info.height, info.animated), (30, 10, false));
        assert_eq!(info.default_format, OutputFormat::Png);
        assert_eq!(info.default_quality, 100);
        assert_eq!(info.source_ext, "png");
    }

    #[test]
    fn edit_infos_answers_every_path_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let mut paths = Vec::new();
        for i in 0..9 {
            let f = dir.path().join(format!("{i}.png"));
            image::RgbaImage::new(10 + i, 5).save(&f).unwrap();
            paths.push(f.to_string_lossy().into_owned());
        }
        paths.insert(4, dir.path().join("gone.png").to_string_lossy().into_owned());
        paths.push("C:\\Windows\\x.png".to_string());
        for threads in [1, 3] {
            let got = edit_infos_impl(&allow, &paths, threads);
            assert_eq!(got.iter().map(|r| r.path.clone()).collect::<Vec<_>>(), paths);
            assert_eq!(got[0].info.as_ref().unwrap().width, 10);
            assert_eq!(got[9].info.as_ref().unwrap().width, 18);
            assert!(got[4].info.is_none() && got[4].error.is_some());
            assert!(matches!(got[10].error, Some(MediaError::AccessDenied(_))));
        }
        assert!(edit_infos_impl(&allow, &[], 4).is_empty());
    }

    #[test]
    fn jpeg_orientation_walks_only_the_app_segments() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit/orient6.jpg");
        assert_eq!(jpeg_orientation(&fixture), 6);
        let bytes = fs::read(&fixture).unwrap();
        let end = app_segments_end(&bytes).unwrap();
        assert!(end > 20 && end < bytes.len(), "{end}");
        assert_eq!(bytes[end], 0xFF);
        assert!(!(0xE0..=0xEF).contains(&bytes[end + 1]) && bytes[end + 1] != 0xFE, "stops at the first non-APP marker");
        // A head that ends inside a segment asks for the rest of it.
        assert!(matches!(app_segments_end(&bytes[..12]), Err(n) if n > 12));
        // A 100 KB COM segment before the EXIF still finds the orientation.
        let mut big = bytes[..2].to_vec();
        big.extend_from_slice(&[0xFF, 0xFE, 0xFF, 0xFF]);
        big.extend(std::iter::repeat_n(b'x', 0xFFFD));
        big.extend_from_slice(&[0xFF, 0xFE, 0x80, 0x00]);
        big.extend(std::iter::repeat_n(b'y', 0x7FFE));
        big.extend_from_slice(&bytes[2..]);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("big.jpg");
        fs::write(&f, &big).unwrap();
        assert_eq!(jpeg_orientation(&f), 6);
    }

    #[test]
    fn replaced_with_a_new_name_moves_the_rows() {
        let db = db();
        let old = "C:\\p\\a.heic";
        let new = "C:\\p\\a.jpg";
        let stat = crate::library::FileStat { size: 1, modified_ms: 1, id: None };
        lock(&db).set_rating(&[(old.to_string(), stat)], 4).unwrap();
        lock(&db).save_edit(old, 1, 1, &rotated()).unwrap();
        let outcome = ExportOutcome { output: new.into(), lossless: false, reencoded: false, replaced: true, edge_moved: 0, depth_reduced: false };
        record_outcome(&db, old, &outcome).unwrap();
        let meta = lock(&db).get_meta(&[old.to_string(), new.to_string()]).unwrap();
        assert!(!meta.contains_key(old));
        assert_eq!(meta[new].stars, 4);
        let (records, _) = lock(&db).get_edits(&[(new.to_string(), 1, 1)]).unwrap();
        assert!(records.is_empty(), "the recipe is done with");
    }

    #[test]
    fn export_payloads_have_exactly_one_of_outcome_or_error() {
        let ok = progress_payload(
            3,
            "p".into(),
            1,
            2,
            Ok(ExportOutcome { output: "o".into(), lossless: true, reencoded: false, replaced: false, edge_moved: 0, depth_reduced: false }),
        );
        let v = serde_json::to_value(&ok).unwrap();
        assert_eq!(v["job"], 3);
        assert_eq!(v["outcome"]["output"], "o");
        assert!(v.get("error").is_none());
        let bad = progress_payload(3, "p".into(), 2, 2, Err(MediaError::DiskFull));
        let v = serde_json::to_value(&bad).unwrap();
        assert_eq!(v["error"]["kind"], "DiskFull");
        assert!(v.get("outcome").is_none());
        let v = serde_json::to_value(ExportFinishedPayload { job: 3, cancelled: true }).unwrap();
        assert_eq!(v["cancelled"], true);
    }
}
