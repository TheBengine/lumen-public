//! Tauri commands for sound: what a file is (with its tags), its waveform and loudness (kept in
//! memory and on disk, shared between the player and the editor), playable copies of formats the
//! webview can't play, the play order of a folder, and saving an edited version.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::audio::decode::AudioInfo;
use crate::audio::levels::{Levels, RangeLevels};
use crate::audio::loudness::{album_run, gain, tagged_gain, Loudness};
use crate::audio::queue::{QueueMode, TrackNumber};
use crate::audio::{analyze, export_with, Analysis, AudioEdit, AudioFormat, AudioOutput, ExportOptions};
use crate::commands::{blocking, lock};
use crate::db::Db;
use crate::edit::output::validate_subfolder;
use crate::edit_commands::{check_allowed, get_edit_settings_impl};
use crate::error::MediaError;
use crate::protocol::{AllowList, ProtocolState};
use crate::thumbs::cache_key;
use crate::transcode::TranscodeError;
use crate::video_commands::{save_copy, save_in_place, ExportClaim, Run};

pub const EVENT_AUDIO_PROGRESS: &str = "audio-progress";
pub const EVENT_AUDIO_EXPORT_PROGRESS: &str = "audio-export-progress";
pub const EVENT_AUDIO_ANALYSIS_PROGRESS: &str = "audio-analysis-progress";
/// Analyses kept in memory, by size (an hour of sound is about 1.7 MB).
const MEMORY_BUDGET: usize = 96 * 1024 * 1024;
/// Analyses kept on disk in `%LOCALAPPDATA%\Lumen\waveforms`.
const DISK_BUDGET: u64 = 512 * 1024 * 1024;
/// A closed view's analysis runs on this long, in case the next view (the editor) wants it.
const CANCEL_GRACE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub path: String,
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisProgress {
    pub path: String,
    pub percent: u8,
    /// The waveform so far, from the start (buckets of the whole sound).
    pub peaks: Option<Vec<[f32; 2]>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioExportOutcome {
    pub output: String,
    pub replaced: bool,
}

fn key(path: &Path) -> Result<String, MediaError> {
    let md = std::fs::metadata(path)?;
    Ok(cache_key(path, md.len(), crate::scan::modified_ms(&md)))
}

// ---------------------------------------------------------------- analysis cache

/// Recent analyses by file (key: path, size and time, so a changed file is analysed again).
static ANALYSES: Mutex<VecDeque<(String, Analysis)>> = Mutex::new(VecDeque::new());

fn remember(k: &str, a: &Analysis) {
    let mut cache = lock(&ANALYSES);
    cache.retain(|(key, _)| key != k);
    cache.push_front((k.to_string(), a.clone()));
    let mut total = 0usize;
    let keep = cache.iter().take_while(|(_, a)| {
        total += a.levels.weight();
        total <= MEMORY_BUDGET
    });
    let n = keep.count().max(1);
    cache.truncate(n);
}

fn recall_memory(k: &str) -> Option<Analysis> {
    let mut cache = lock(&ANALYSES);
    let i = cache.iter().position(|(key, _)| key == k)?;
    let hit = cache.remove(i)?;
    let a = hit.1.clone();
    cache.push_front(hit);
    Some(a)
}

/// `%LOCALAPPDATA%\Lumen\waveforms` (None when it can't be found or made).
fn waveform_dir(app: &AppHandle) -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = match app.path().local_data_dir() {
            Ok(d) => d.join("Lumen").join("waveforms"),
            Err(e) => {
                eprintln!("lumen: no folder for waveforms: {e}");
                return None;
            }
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("lumen: could not create {}: {e}", dir.display());
            return None;
        }
        let pruned = dir.clone();
        if let Err(e) = std::thread::Builder::new().name("waveform-prune".into()).spawn(move || prune_waveforms(&pruned, DISK_BUDGET)) {
            eprintln!("lumen: could not start pruning waveforms: {e}");
        }
        Some(dir)
    })
    .clone()
}

/// Removes the least recently used waveform files above `budget` bytes, and stale partial files.
pub(crate) fn prune_waveforms(dir: &Path, budget: u64) {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            eprintln!("lumen: could not list {}: {e}", dir.display());
            return;
        }
    };
    let remove = |p: &Path| {
        if let Err(e) = std::fs::remove_file(p) {
            eprintln!("lumen: could not remove {}: {e}", p.display());
        }
    };
    let mut files = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        match p.extension().and_then(|x| x.to_str()) {
            Some("part") => remove(&p),
            Some("bin") => {
                if let Ok(md) = e.metadata() {
                    files.push((md.modified().unwrap_or(std::time::UNIX_EPOCH), md.len(), p));
                }
            }
            _ => {}
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    for (_, len, p) in files {
        if total <= budget {
            break;
        }
        remove(&p);
        total -= len;
    }
}

fn load_disk(dir: &Path, k: &str, path: &Path) -> Option<Analysis> {
    let file = dir.join(format!("{k}.bin"));
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("lumen: could not read {}: {e}", file.display());
            return None;
        }
    };
    let levels = match Levels::from_bytes(&bytes) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("lumen: {} is damaged ({e}); analysing again", file.display());
            if let Err(e) = std::fs::remove_file(&file) {
                eprintln!("lumen: could not remove {}: {e}", file.display());
            }
            return None;
        }
    };
    // Recently used: pruning goes by modified time.
    if let Err(e) = std::fs::File::options().write(true).open(&file).and_then(|f| f.set_modified(std::time::SystemTime::now())) {
        eprintln!("lumen: could not touch {}: {e}", file.display());
    }
    let info = match crate::audio::decode::open(path) {
        Ok(r) => r.info().clone(),
        Err(e) => {
            eprintln!("lumen: {} can't be opened: {e}", path.display());
            return None;
        }
    };
    (info.sample_rate == levels.rate).then(|| Analysis::from_levels(info, levels))
}

fn save_disk(dir: &Path, k: &str, levels: &Levels) {
    let file = dir.join(format!("{k}.bin"));
    let part = dir.join(format!("{k}.part"));
    let result = std::fs::write(&part, levels.to_bytes()).and_then(|()| std::fs::rename(&part, &file));
    if let Err(e) = result {
        eprintln!("lumen: could not store the waveform {}: {e}", file.display());
        if let Err(e) = std::fs::remove_file(&part) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("lumen: could not remove {}: {e}", part.display());
            }
        }
    }
}

fn recall(k: &str, dir: Option<&Path>, path: &Path) -> Option<Analysis> {
    if let Some(a) = recall_memory(k) {
        return Some(a);
    }
    let a = load_disk(dir?, k, path)?;
    remember(k, &a);
    Some(a)
}

// ---------------------------------------------------------------- the analysis running now

type Outcome = Result<Analysis, MediaError>;

#[derive(Default)]
struct Slot {
    done: Mutex<Option<Outcome>>,
    ready: Condvar,
}

struct Running {
    key: String,
    cancel: Arc<AtomicBool>,
    /// Views waiting for this analysis; it is cancelled when the last one leaves.
    wants: usize,
    slot: Arc<Slot>,
}

/// One analysis at a time: a request for the same file waits for it, one for another file stops
/// it (the user moved on).
static ANALYZING: Mutex<Option<Running>> = Mutex::new(None);

fn cancel_others(k: &str) {
    if let Some(r) = lock(&ANALYZING).as_ref() {
        if r.key != k {
            r.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn cancelled() -> MediaError {
    MediaError::Io("cancelled".to_string())
}

/// Ends the analysing request's turn however `analyze` ends, a panic in a decoder included: the
/// running slot is freed and the requests waiting on it get the outcome (else they would wait
/// forever).
struct Finish<'a> {
    slot: &'a Slot,
    cancel: &'a Arc<AtomicBool>,
    outcome: Option<Outcome>,
}

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        {
            let mut running = lock(&ANALYZING);
            if running.as_ref().is_some_and(|r| Arc::ptr_eq(&r.cancel, self.cancel)) {
                *running = None;
            }
        }
        let outcome = self.outcome.take().unwrap_or_else(|| {
            eprintln!("lumen: reading the sound stopped unexpectedly");
            Err(MediaError::Decode("reading the sound failed".to_string()))
        });
        *lock(&self.slot.done) = Some(outcome);
        self.slot.ready.notify_all();
    }
}

type Analyze<'a> = dyn Fn(&Path, &AtomicBool, &dyn Fn(f32, Option<Vec<[f32; 2]>>)) -> Result<Analysis, TranscodeError> + 'a;

pub(crate) fn analyze_impl(
    path: &Path,
    dir: Option<&Path>,
    progress: &dyn Fn(f32, Option<Vec<[f32; 2]>>),
) -> Result<Analysis, MediaError> {
    analyze_with(path, dir, progress, &|p, cancel, progress| analyze(p, cancel, progress))
}

fn analyze_with(path: &Path, dir: Option<&Path>, progress: &dyn Fn(f32, Option<Vec<[f32; 2]>>), run: &Analyze<'_>) -> Result<Analysis, MediaError> {
    let k = key(path)?;
    if let Some(a) = recall(&k, dir, path) {
        cancel_others(&k);
        return Ok(a);
    }
    let (slot, cancel, owner) = {
        let mut running = lock(&ANALYZING);
        match running.as_mut() {
            Some(r) if r.key == k => {
                r.wants += 1;
                (r.slot.clone(), r.cancel.clone(), false)
            }
            other => {
                if let Some(r) = other {
                    r.cancel.store(true, Ordering::Relaxed);
                }
                let r = Running { key: k.clone(), cancel: Arc::new(AtomicBool::new(false)), wants: 1, slot: Arc::new(Slot::default()) };
                let out = (r.slot.clone(), r.cancel.clone(), true);
                *running = Some(r);
                out
            }
        }
    };
    if !owner {
        let mut done = lock(&slot.done);
        while done.is_none() {
            done = slot.ready.wait(done).unwrap_or_else(|e| e.into_inner());
        }
        return done.clone().unwrap_or_else(|| Err(cancelled()));
    }
    let mut finish = Finish { slot: &slot, cancel: &cancel, outcome: None };
    let result = match run(path, &cancel, progress) {
        Ok(a) => Ok(a),
        Err(TranscodeError::Cancelled) => Err(cancelled()),
        Err(TranscodeError::Failed(e)) => Err(e),
    };
    if let Ok(a) = &result {
        remember(&k, a);
        if let Some(dir) = dir {
            save_disk(dir, &k, &a.levels);
        }
    }
    finish.outcome = Some(result.clone());
    drop(finish);
    result
}

/// A view no longer needs the analysis of `path`. When no view wants it any more, it stops after
/// `grace` (a view opened right after, e.g. the editor from the player, picks it up instead).
pub(crate) fn release_analysis(path: &Path, grace: Duration) -> Result<(), MediaError> {
    let k = key(path)?;
    let target = {
        let mut running = lock(&ANALYZING);
        match running.as_mut() {
            Some(r) if r.key == k => {
                r.wants = r.wants.saturating_sub(1);
                if r.wants > 0 {
                    return Ok(());
                }
                r.cancel.clone()
            }
            _ => return Ok(()),
        }
    };
    std::thread::sleep(grace);
    if let Some(r) = lock(&ANALYZING).as_ref() {
        if Arc::ptr_eq(&r.cancel, &target) && r.wants == 0 {
            r.cancel.store(true, Ordering::Relaxed);
        }
    }
    Ok(())
}

fn progress_emitter<'a>(app: &'a AppHandle, event: &'static str, path: &'a str) -> impl Fn(f32) + 'a {
    let last = AtomicU8::new(u8::MAX);
    move |fraction: f32| {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
        if last.swap(percent, Ordering::Relaxed) == percent {
            return;
        }
        if let Err(e) = app.emit(event, Progress { path: path.to_string(), percent }) {
            eprintln!("lumen: could not emit {event}: {e}");
        }
    }
}

/// What a sound file is (codec, sample rate, bit depth, bitrate, tags). Quick: no decoding.
#[tauri::command]
pub async fn audio_info(app: AppHandle, path: String) -> Result<AudioInfo, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        let p = Path::new(&path);
        let mut info = crate::audio::decode::open(p)?.info().clone();
        match crate::audio::tags::read_tags(p) {
            Ok(tags) => {
                if let Some(t) = &tags {
                    info.title = info.title.take().or_else(|| t.title.clone());
                    info.artist = info.artist.take().or_else(|| t.artist.clone());
                    info.album = info.album.take().or_else(|| t.album.clone());
                }
                info.tags = tags;
            }
            Err(e) => eprintln!("lumen: no tags read from {path}: {e}"),
        }
        Ok(info)
    })
    .await
}

/// The analysis of the sound on screen, telling the page how far it is.
fn analyze_shown(app: &AppHandle, path: &str) -> Result<Analysis, MediaError> {
    let dir = waveform_dir(app);
    let progress = |f: f32, peaks: Option<Vec<[f32; 2]>>| {
        let event = AnalysisProgress { path: path.to_string(), percent: (f.clamp(0.0, 1.0) * 100.0) as u8, peaks };
        if let Err(e) = app.emit(EVENT_AUDIO_ANALYSIS_PROGRESS, event) {
            eprintln!("lumen: could not emit {EVENT_AUDIO_ANALYSIS_PROGRESS}: {e}");
        }
    };
    analyze_impl(Path::new(path), dir.as_deref(), &progress)
}

/// Decodes the whole file once: waveform, loudness, peaks. Remembered per file version (memory
/// and disk); emits `audio-analysis-progress` with the waveform so far.
#[tauri::command]
pub async fn analyze_audio(app: AppHandle, path: String) -> Result<Analysis, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        analyze_shown(app, &path)
    })
    .await
}

/// The player or editor of `path` closed: its analysis stops unless another view wants it.
#[tauri::command]
pub async fn cancel_analysis(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        release_analysis(Path::new(&path), CANCEL_GRACE)
    })
    .await
}

fn analysed(app: &AppHandle, path: &str) -> Result<Analysis, MediaError> {
    let p = Path::new(path);
    let k = key(p)?;
    recall(&k, waveform_dir(app).as_deref(), p).ok_or_else(|| MediaError::NotFound("the sound is still being read".into()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizeInfo {
    /// What Normalize adds, dB.
    pub gain_db: f64,
    #[serde(flatten)]
    pub levels: RangeLevels,
}

/// Loudness, peaks and the Normalize gain of the parts `edit` keeps (from the analysis; no
/// decoding). Saving uses the same numbers.
#[tauri::command]
pub async fn audio_normalize_gain(app: AppHandle, path: String, edit: AudioEdit) -> Result<NormalizeInfo, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        let (gain_db, levels) = analysed(app, &path)?.normalize_for(&edit);
        Ok(NormalizeInfo { gain_db, levels })
    })
    .await
}

/// The waveform of `[start, end)` seconds as exactly `columns` [low, high] pairs (zooming).
#[tauri::command]
pub async fn audio_peaks(app: AppHandle, path: String, start: f64, end: f64, columns: usize) -> Result<Vec<[f32; 2]>, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        if !start.is_finite() || !end.is_finite() || end <= start {
            return Err(MediaError::Unsupported("audio peaks: the range is not valid".into()));
        }
        Ok(analysed(app, &path)?.levels.peaks(start, end, columns))
    })
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SoundBounds {
    pub start: f64,
    pub end: f64,
}

/// Where the sound starts and ends once leading and trailing silence (below `threshold_db`,
/// default -50 dBFS) is left out, with `pad` seconds kept (default 0.1). `None`: all silent.
#[tauri::command]
pub async fn audio_silence_bounds(
    app: AppHandle,
    path: String,
    threshold_db: Option<f64>,
    pad: Option<f64>,
) -> Result<Option<SoundBounds>, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        let threshold = threshold_db.unwrap_or(-50.0).clamp(-90.0, -10.0);
        let pad = pad.unwrap_or(0.1).clamp(0.0, 2.0);
        Ok(analysed(app, &path)?.levels.sound_bounds(threshold, pad).map(|(start, end)| SoundBounds { start, end }))
    })
    .await
}

/// Track numbers read before, by file version: the queue is asked again whenever the folder's
/// list is rebuilt, and a folder's tags are read once.
const TRACK_NUMBERS_KEPT: usize = 50_000;

type TrackKey = (String, u64, i64);

fn track_cache() -> &'static Mutex<lru::LruCache<TrackKey, Option<TrackNumber>>> {
    static CACHE: OnceLock<Mutex<lru::LruCache<TrackKey, Option<TrackNumber>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(lru::LruCache::new(std::num::NonZeroUsize::new(TRACK_NUMBERS_KEPT).unwrap_or(std::num::NonZeroUsize::MIN))))
}

/// Album, disc and track of one file (remembered per file version).
fn track_number_of(path: &str) -> Option<TrackNumber> {
    let p = Path::new(path);
    let md = match std::fs::metadata(p) {
        Ok(md) => md,
        Err(e) => {
            eprintln!("lumen: no track number read from {path}: {e}");
            return None;
        }
    };
    let k = (path.to_string(), md.len(), crate::scan::modified_ms(&md));
    if let Some(hit) = lock(track_cache()).get(&k) {
        return hit.clone();
    }
    let n = crate::audio::queue::track_number(p);
    lock(track_cache()).put(k, n.clone());
    n
}

/// Album, disc and track of each file, read in parallel.
fn track_numbers(paths: &[String]) -> Vec<Option<TrackNumber>> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let chunk = paths.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let parts: Vec<_> = paths.chunks(chunk).map(|c| s.spawn(move || c.iter().map(|p| track_number_of(p)).collect::<Vec<_>>())).collect();
        parts
            .into_iter()
            .flat_map(|h| {
                h.join().unwrap_or_else(|_| {
                    eprintln!("lumen: reading track numbers failed");
                    Vec::new()
                })
            })
            .collect()
    })
}

/// Which sound a gain is asked for: the one playing, or the one after it. A newer question of the
/// same kind ends the measuring for the older one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GainFor {
    Now,
    Next,
}

/// The measuring under way for each `GainFor`.
static MEASURING: Mutex<[Option<Arc<AtomicBool>>; 2]> = Mutex::new([None, None]);
/// Held while an album is measured, so the same songs are not read twice at once.
static MEASURE_TURN: Mutex<()> = Mutex::new(());

fn loudness_of(a: &Analysis) -> Loudness {
    Loudness { lufs: a.loudness, peak_db: a.true_peak_db.or(a.peak_db), seconds: a.duration }
}

/// How loud `path` is, measured (and remembered) when it isn't known. Unlike [`analyze_with`] it
/// leaves the analysis of the sound on screen alone.
fn measure(path: &Path, dir: Option<&Path>, cancel: &AtomicBool) -> Result<Loudness, MediaError> {
    let k = key(path)?;
    if let Some(a) = recall(&k, dir, path) {
        return Ok(loudness_of(&a));
    }
    match analyze(path, cancel, &|_, _| {}) {
        Ok(a) => {
            remember(&k, &a);
            if let Some(dir) = dir {
                save_disk(dir, &k, &a.levels);
            }
            Ok(loudness_of(&a))
        }
        Err(TranscodeError::Cancelled) => Err(cancelled()),
        Err(TranscodeError::Failed(e)) => Err(e),
    }
}

/// Measures `paths` a few at a time (one at a time from a hard disk or the network). A sound that can't be read, or
/// that is only online, is left out.
fn measure_all(paths: &[String], dir: Option<&Path>, cancel: &AtomicBool) -> Vec<Loudness> {
    let hard_disk = paths.first().and_then(|p| Path::new(p).parent()).is_some_and(|d| matches!(crate::disk::kind_of(d), crate::disk::DiskKind::Spinning(_) | crate::disk::DiskKind::Network));
    let threads = if hard_disk { 1 } else { std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 6) };
    let at = std::sync::atomic::AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads.min(paths.len()) {
            s.spawn(|| {
                while let Some(p) = paths.get(at.fetch_add(1, Ordering::Relaxed)) {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let path = Path::new(p);
                    if crate::cloud::path_online_only(path) {
                        continue;
                    }
                    match measure(path, dir, cancel) {
                        Ok(l) => lock(&found).push(l),
                        Err(_) if cancel.load(Ordering::Relaxed) => return,
                        Err(e) => eprintln!("lumen: the loudness of {p} could not be measured: {e}"),
                    }
                }
            });
        }
    });
    found.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// The gain (dB) that plays `path` as loud as other sounds: from its ReplayGain values, else
/// measured. `order` is the play order around it when albums play in order (empty when shuffled):
/// the songs of one album then share one gain. Null when a newer question took over.
#[tauri::command]
pub async fn sound_gain(app: AppHandle, path: String, order: Vec<String>, what: GainFor) -> Result<Option<f64>, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        for p in &order {
            check_allowed(&st.allow, p)?;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(older) = lock(&MEASURING)[what as usize].replace(cancel.clone()) {
            older.store(true, Ordering::Relaxed);
        }
        let album = match order.iter().position(|p| *p == path) {
            Some(at) => order[album_run(&track_numbers(&order), at)].to_vec(),
            None => vec![path.clone()],
        };
        let p = Path::new(&path);
        match crate::audio::tags::read_tags(p) {
            Ok(Some(t)) => {
                if let Some(g) = tagged_gain(&t.replay_gain, album.len() > 1) {
                    return Ok(Some(g));
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("lumen: no tags read from {path}: {e}"),
        }
        let dir = waveform_dir(app);
        // The sound on screen is being read for its waveform: that reading is shared.
        let shown = (what == GainFor::Now).then(|| analyze_shown(app, &path).map(|a| loudness_of(&a)));
        if album.len() == 1 {
            let one = match shown {
                Some(r) => r,
                None => measure(p, dir.as_deref(), &cancel),
            };
            return match one {
                Ok(l) => Ok(gain(&[l]).or(Some(0.0))),
                Err(_) if cancel.load(Ordering::Relaxed) => Ok(None),
                Err(e) => Err(e),
            };
        }
        let _turn = lock(&MEASURE_TURN);
        let all = measure_all(&album, dir.as_deref(), &cancel);
        Ok(if cancel.load(Ordering::Relaxed) { None } else { gain(&all).or(Some(0.0)) })
    })
    .await
}

/// The order a folder's sounds play in: album by album by disc/track tags when every file has a
/// track number (else as given), or shuffled with `seed`, starting with `first` (playing now).
#[tauri::command]
pub async fn audio_queue_order(app: AppHandle, paths: Vec<String>, mode: QueueMode, seed: u64, first: Option<String>) -> Result<Vec<String>, MediaError> {
    blocking(&app, move |_, st| {
        for p in &paths {
            check_allowed(&st.allow, p)?;
        }
        let numbers = if mode == QueueMode::Folder { track_numbers(&paths) } else { Vec::new() };
        Ok(crate::audio::queue::order(paths, mode, seed, &numbers, first.as_deref()))
    })
    .await
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagWrite {
    pub path: String,
    /// Why this file was left as it was.
    pub error: Option<String>,
    /// Puts back what this file had (for Undo).
    pub undo: Option<crate::audio::tags::TagPatch>,
    /// The file's version (`modifiedMs`, as listings give it) after the write, so a player that let
    /// go of it meanwhile goes on with the new version without waiting for the folder watcher.
    pub modified_ms: Option<i64>,
}

/// What a sound keeps when only its tags are rewritten (its samples stay the same): its playable
/// copy (so a sound playing from one goes on) and its analysis.
#[derive(Clone, Copy, Default)]
pub(crate) struct Kept<'a> {
    pub audios: Option<&'a crate::video_cache::VideoCache>,
    pub waveforms: Option<&'a Path>,
}

/// The analysis of version `before` of `path` now belongs to the file as it is.
fn follow_analysis(before: &str, path: &Path, dir: Option<&Path>) {
    let now = match key(path) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("lumen: the analysis of {} can't follow its change: {e}", path.display());
            return;
        }
    };
    if now == before {
        return;
    }
    let old = {
        let mut cache = lock(&ANALYSES);
        let i = cache.iter().position(|(k, _)| k == before);
        i.and_then(|i| cache.remove(i)).map(|(_, a)| a)
    };
    if let Some(a) = old {
        // The tags shown with it are read again.
        match crate::audio::decode::open(path) {
            Ok(r) => {
                let mut a = a;
                let info = AudioInfo { frames: a.info.frames, frames_exact: true, ..r.info().clone() };
                a.info = info;
                remember(&now, &a);
            }
            Err(e) => eprintln!("lumen: {} can't be opened after its tags changed: {e}", path.display()),
        }
    }
    if let Some(dir) = dir {
        let (from, to) = (dir.join(format!("{before}.bin")), dir.join(format!("{now}.bin")));
        match std::fs::rename(&from, &to) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("lumen: could not move the waveform {} to {}: {e}", from.display(), to.display()),
        }
    }
}

/// Changes the tags of every file in `paths` as `patch` says (only the fields it names), in
/// parallel. Each result says whether it worked and holds the patch that undoes it. What `kept`
/// names follows each file to its new version.
pub(crate) fn write_audio_tags_impl(
    allow: &AllowList,
    paths: &[String],
    patch: &crate::audio::tags::TagPatch,
    kept: Kept,
) -> Result<Vec<TagWrite>, MediaError> {
    for p in paths {
        check_allowed(allow, p)?;
    }
    if patch.is_empty() {
        return Ok(paths.iter().map(|p| TagWrite { path: p.clone(), error: None, undo: None, modified_ms: None }).collect());
    }
    let one = |p: &String| {
        let path = Path::new(p);
        let before = match crate::audio::tags::read_tags(path) {
            Ok(t) => t.unwrap_or_default(),
            Err(e) => return TagWrite { path: p.clone(), error: Some(e.to_string()), undo: None, modified_ms: None },
        };
        let copy = kept.audios.and_then(|a| a.version(path).ok());
        let analysis = key(path).ok();
        match crate::audio::tags::write_tags(path, patch) {
            Ok(()) => {
                if let (Some(audios), Some(v)) = (kept.audios, &copy) {
                    audios.follow(v, path);
                }
                if let Some(k) = &analysis {
                    follow_analysis(k, path, kept.waveforms);
                }
                let modified_ms = match std::fs::metadata(path) {
                    Ok(md) => Some(crate::scan::modified_ms(&md)),
                    Err(e) => {
                        eprintln!("lumen: {p} can't be read after its tags changed: {e}");
                        None
                    }
                };
                TagWrite { path: p.clone(), error: None, undo: Some(patch.undo_of(&before)), modified_ms }
            }
            Err(e) => {
                eprintln!("lumen: could not write the tags of {p}: {e}");
                TagWrite { path: p.clone(), error: Some(e.to_string()), undo: None, modified_ms: None }
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let chunk = paths.len().div_ceil(threads).max(1);
    Ok(std::thread::scope(|s| {
        let parts: Vec<_> = paths.chunks(chunk).map(|c| s.spawn(move || c.iter().map(one).collect::<Vec<_>>())).collect();
        parts
            .into_iter()
            .zip(paths.chunks(chunk))
            .flat_map(|(h, c)| {
                h.join().unwrap_or_else(|_| {
                    eprintln!("lumen: writing tags failed");
                    c.iter().map(|p| TagWrite { path: p.clone(), error: Some("writing the tags failed".into()), undo: None, modified_ms: None }).collect()
                })
            })
            .collect()
    }))
}

/// Changes tags of one or many sounds (see `write_audio_tags_impl`).
#[tauri::command]
pub async fn write_audio_tags(app: AppHandle, paths: Vec<String>, patch: crate::audio::tags::TagPatch) -> Result<Vec<TagWrite>, MediaError> {
    blocking(&app, move |app, st| {
        let audios = app.state::<ProtocolState>().audios.clone();
        let dir = waveform_dir(app);
        write_audio_tags_impl(&st.allow, &paths, &patch, Kept { audios: Some(&audios), waveforms: dir.as_deref() })
    })
    .await
}

/// The highest frequency in a sound and the range its spectrogram (`spectrum` route) shows.
/// Decodes the file once per version; asking for another sound stops a running one.
#[tauri::command]
pub async fn audio_spectrum(app: AppHandle, path: String) -> Result<crate::audio::spectrum::SpectrumInfo, MediaError> {
    blocking(&app, move |_, st| {
        check_allowed(&st.allow, &path)?;
        Ok(crate::audio::spectrum::spectrum(Path::new(&path))?.info)
    })
    .await
}

/// Makes a lossless FLAC copy of a sound the webview can't play (served by the `audio` route).
#[tauri::command]
pub async fn prepare_audio(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        let audios = app.state::<ProtocolState>().audios.clone();
        let progress = progress_emitter(app, EVENT_AUDIO_PROGRESS, &path);
        audios.prepare(Path::new(&path), &progress)
    })
    .await
}

#[tauri::command]
pub async fn cancel_audio(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        app.state::<ProtocolState>().audios.cancel(Path::new(&path));
        Ok(())
    })
    .await
}

pub(crate) fn export_audio_impl(
    allow: &AllowList,
    db: &Mutex<Db>,
    path: &str,
    edit: &AudioEdit,
    format: Option<AudioFormat>,
    replace: bool,
    run: &dyn Fn(&Path, &Path, AudioFormat) -> Result<(), TranscodeError>,
) -> Result<AudioExportOutcome, MediaError> {
    check_allowed(allow, path)?;
    edit.validate()?;
    let source = Path::new(path);
    let ext = source.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let format = match format {
        Some(f) => f,
        None => AudioFormat::same_as(&ext, crate::audio::decode::open(source)?.info()),
    };
    let same_file_type = format.extension() == ext;
    if edit.is_unchanged() && same_file_type {
        return Err(MediaError::Unsupported("there is nothing to save: the sound is unchanged".to_string()));
    }
    let job: Run = &|s, t| run(s, t, format);
    let output = if replace {
        let target = save_in_place(source, format.extension(), job)?;
        let new = target.to_string_lossy().into_owned();
        if new != path {
            if let Err(e) = lock(db).path_changed(path, &new) {
                eprintln!("lumen: could not move the rating of {path} to {new}: {e}");
            }
        }
        target
    } else {
        let subfolder = validate_subfolder(&get_edit_settings_impl(db)?.output_subfolder)?;
        save_copy(source, &subfolder, format.extension(), job)?
    };
    Ok(AudioExportOutcome { output: output.to_string_lossy().into_owned(), replaced: replace })
}

/// Writes the edited sound: a plain trim of an MP3 kept as MP3 is cut without re-encoding (tags
/// and cover kept as they are), one of AAC in M4A or Opus by FFmpeg's stream copy when FFmpeg is
/// installed; everything else goes through the decoder and an encoder.
pub(crate) fn write_sound(
    source: &Path,
    target: &Path,
    edit: &AudioEdit,
    format: AudioFormat,
    opts: &ExportOptions,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<Option<Analysis>, TranscodeError> {
    let codec = match crate::audio::decode::open(source) {
        Ok(r) => r.info().codec.clone(),
        Err(e) => return Err(TranscodeError::Failed(e)),
    };
    if let Some(muxer) = crate::audio::stream_copy::ffmpeg_muxer(source, &codec, edit, format, &opts.output).filter(|_| crate::ffmpeg::tools().is_some()) {
        let length = edit.end.or(opts.analysis.as_ref().map(|a| a.duration)).map(|e| e - edit.start);
        match crate::audio::stream_copy::trim_ffmpeg(source, target, edit.start, edit.end, muxer, length, cancel, &|f| progress(f * 0.95)) {
            Ok(()) => {
                crate::audio::tags::copy_tags(source, target, false).map_err(TranscodeError::Failed)?;
                progress(1.0);
                return Ok(None);
            }
            Err(TranscodeError::Cancelled) => return Err(TranscodeError::Cancelled),
            Err(TranscodeError::Failed(e)) => {
                eprintln!("lumen: cutting {} with FFmpeg failed ({e}); re-encoding", source.display());
                if let Err(e) = std::fs::remove_file(target) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(TranscodeError::Failed(e.into()));
                    }
                }
            }
        }
    }
    if crate::audio::stream_copy::applies(source, edit, format, &opts.output) {
        match crate::audio::stream_copy::trim_mp3(source, target, edit.start, edit.end, cancel) {
            Ok(()) => {
                progress(1.0);
                return Ok(None);
            }
            Err(TranscodeError::Cancelled) => return Err(TranscodeError::Cancelled),
            Err(TranscodeError::Failed(e)) => {
                eprintln!("lumen: cutting {} without re-encoding failed ({e}); re-encoding", source.display());
                if let Err(e) = std::fs::remove_file(target) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(TranscodeError::Failed(e.into()));
                    }
                }
            }
        }
    }
    export_with(source, target, edit, format, opts, cancel, progress)
}

/// Saves the sound at `path` with `edit` applied, as `format` (`None`: same as the source),
/// encoded as `output` says (`None`: the defaults).
#[tauri::command]
pub async fn export_audio(
    app: AppHandle,
    path: String,
    edit: AudioEdit,
    format: Option<AudioFormat>,
    replace: bool,
    output: Option<AudioOutput>,
) -> Result<AudioExportOutcome, MediaError> {
    blocking(&app, move |app, st| {
        // Freed when dropped, also when the export panics.
        let claim = ExportClaim::take()?;
        let dir = waveform_dir(app);
        let p = Path::new(&path);
        let known = key(p).ok().and_then(|k| recall(&k, dir.as_deref(), p));
        let progress = progress_emitter(app, EVENT_AUDIO_EXPORT_PROGRESS, &path);
        let opts = ExportOptions { output: output.unwrap_or_default(), analysis: known, copy_tags: true };
        let run = |s: &Path, t: &Path, f: AudioFormat| {
            let made = write_sound(s, t, &edit, f, &opts, claim.cancel_flag(), &progress)?;
            if let (Some(a), Ok(k)) = (made, key(s)) {
                remember(&k, &a);
            }
            Ok(())
        };
        export_audio_impl(&st.allow, &st.db, &path, &edit, format, replace, &run)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, AllowList, Mutex<Db>, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let allow = AllowList::new();
        allow.set_folder(dir.path().to_path_buf());
        let src = dir.path().join("song.wav");
        let mut s = crate::audio::encode::WavSink::create(&src, 44_100, 2, crate::audio::encode::WavSamples::Int16, false).unwrap();
        use crate::audio::encode::Sink;
        s.write(&vec![0.1; 44_100 * 2]).unwrap();
        Box::new(s).finish().unwrap();
        (dir, allow, Mutex::new(Db::open_in_memory().unwrap()), src)
    }

    fn real(s: &Path, t: &Path, f: AudioFormat) -> Result<(), TranscodeError> {
        crate::audio::export(s, t, &AudioEdit { gain_db: -3.0, ..Default::default() }, f, &AtomicBool::new(false), &|_| {})
    }

    #[test]
    fn tags_are_written_to_many_files_with_an_undo_each() {
        use crate::audio::tags::{read_tags, TagPatch};
        let (dir, allow, _db, src) = setup();
        let other = dir.path().join("two.wav");
        fs::copy(&src, &other).unwrap();
        let paths = vec![src.to_string_lossy().into_owned(), other.to_string_lossy().into_owned(), dir.path().join("gone.wav").to_string_lossy().into_owned()];
        let patch = TagPatch { album: Some("Live".into()), year: Some(2020), ..Default::default() };
        let out = write_audio_tags_impl(&allow, &paths, &patch, Kept::default()).unwrap();
        assert_eq!(out.len(), 3);
        assert!(out[0].error.is_none() && out[1].error.is_none() && out[2].error.is_some());
        // Each written file reports its new version, as the folder listing will show it.
        let listed = |p: &std::path::Path| Some(crate::scan::modified_ms(&fs::metadata(p).unwrap()));
        assert_eq!((out[0].modified_ms, out[1].modified_ms, out[2].modified_ms), (listed(&src), listed(&other), None));
        assert_eq!(out[0].undo.as_ref().unwrap().album.as_deref(), Some(""));
        let t = read_tags(&other).unwrap().unwrap();
        assert_eq!((t.album.as_deref(), t.year), (Some("Live"), Some(2020)));
        // Undo with each file's own patch.
        write_audio_tags_impl(&allow, &paths[1..2], out[1].undo.as_ref().unwrap(), Kept::default()).unwrap();
        assert_eq!(read_tags(&other).unwrap().and_then(|t| t.album), None);
        // Outside the open folders nothing is touched.
        let outside = tempfile::tempdir().unwrap().path().join("x.wav").to_string_lossy().into_owned();
        assert!(write_audio_tags_impl(&allow, &[outside], &patch, Kept::default()).is_err());
    }

    #[test]
    fn copy_uses_the_chosen_format_and_never_overwrites() {
        let (dir, allow, db, src) = setup();
        let path = src.to_string_lossy().into_owned();
        let edit = AudioEdit { gain_db: -3.0, ..Default::default() };
        let a = export_audio_impl(&allow, &db, &path, &edit, Some(AudioFormat::Flac), false, &real).unwrap();
        let b = export_audio_impl(&allow, &db, &path, &edit, None, false, &real).unwrap();
        assert_eq!(Path::new(&a.output), dir.path().join("Redigeret").join("song.flac"));
        assert_eq!(Path::new(&b.output), dir.path().join("Redigeret").join("song.wav"));
        assert!(src.exists());
    }

    #[test]
    fn unchanged_same_format_is_refused_but_converting_is_allowed() {
        let (dir, allow, db, src) = setup();
        let path = src.to_string_lossy().into_owned();
        let e = export_audio_impl(&allow, &db, &path, &AudioEdit::default(), None, false, &real).unwrap_err();
        assert!(matches!(e, MediaError::Unsupported(_)));
        let out = export_audio_impl(&allow, &db, &path, &AudioEdit::default(), Some(AudioFormat::Flac), true, &real).unwrap();
        assert_eq!(Path::new(&out.output), dir.path().join("song.flac"));
        assert!(!src.exists());
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("song.flac")]);
    }

    fn long_wav(dir: &Path, name: &str, seconds: f64) -> PathBuf {
        let p = dir.join(name);
        crate::audio::tests::sine_wav(&p, 44_100, 2, crate::audio::encode::WavSamples::Int16, seconds);
        p
    }

    /// The analysis tests share the one global "running" slot: run them one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn a_second_request_for_the_same_file_waits_for_the_first() {
        let _one = lock(&SERIAL);
        let dir = tempfile::tempdir().unwrap();
        let src = long_wav(dir.path(), "a.wav", 5.0);
        let store = tempfile::tempdir().unwrap();
        let (a, b) = std::thread::scope(|s| {
            let first = s.spawn(|| analyze_impl(&src, Some(store.path()), &|_, _| {}));
            std::thread::sleep(Duration::from_millis(30));
            let second = s.spawn(|| analyze_impl(&src, Some(store.path()), &|_, _| {}));
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_eq!(a.unwrap().frames, b.unwrap().frames);
        // Stored on disk and read back from there once memory forgets it.
        lock(&ANALYSES).clear();
        let k = key(&src).unwrap();
        assert!(store.path().join(format!("{k}.bin")).exists());
        let again = recall(&k, Some(store.path()), &src).unwrap();
        assert_eq!(again.frames, 5 * 44_100);
    }

    #[test]
    fn released_analysis_stops_unless_picked_up() {
        let _one = lock(&SERIAL);
        let dir = tempfile::tempdir().unwrap();
        let src = long_wav(dir.path(), "b.wav", 120.0);
        let result = std::thread::scope(|s| {
            let job = s.spawn(|| analyze_impl(&src, None, &|_, _| {}));
            while lock(&ANALYZING).is_none() {
                std::thread::sleep(Duration::from_millis(2));
            }
            release_analysis(&src, Duration::from_millis(10)).unwrap();
            job.join().unwrap()
        });
        assert_eq!(result.unwrap_err(), cancelled());
        // Released, then wanted again within the grace: it runs to the end.
        let other = long_wav(dir.path(), "c.wav", 8.0);
        let result = std::thread::scope(|s| {
            let job = s.spawn(|| analyze_impl(&other, None, &|_, _| {}));
            while lock(&ANALYZING).is_none() {
                std::thread::sleep(Duration::from_millis(2));
            }
            let release = s.spawn(|| release_analysis(&other, Duration::from_millis(150)));
            std::thread::sleep(Duration::from_millis(30));
            let joined = s.spawn(|| analyze_impl(&other, None, &|_, _| {}));
            release.join().unwrap().unwrap();
            (job.join().unwrap(), joined.join().unwrap())
        });
        assert!(result.0.is_ok() && result.1.is_ok(), "{result:?}");
    }

    #[test]
    fn a_panic_while_reading_fails_the_waiting_requests_and_frees_the_slot() {
        let _one = lock(&SERIAL);
        let dir = tempfile::tempdir().unwrap();
        let src = long_wav(dir.path(), "p.wav", 1.0);
        let go = AtomicBool::new(false);
        let (owner, joined) = std::thread::scope(|s| {
            let owner = s.spawn(|| {
                analyze_with(&src, None, &|_, _| {}, &|_, _, _| {
                    while !go.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    panic!("a damaged file");
                })
            });
            while lock(&ANALYZING).is_none() {
                std::thread::sleep(Duration::from_millis(2));
            }
            let joined = s.spawn(|| analyze_with(&src, None, &|_, _| {}, &|_, _, _| unreachable!("joins the running one")));
            while lock(&ANALYZING).as_ref().map(|r| r.wants) != Some(2) {
                std::thread::sleep(Duration::from_millis(2));
            }
            go.store(true, Ordering::SeqCst);
            (owner.join(), joined.join().unwrap())
        });
        assert!(owner.is_err(), "the owner panicked");
        assert!(matches!(joined, Err(MediaError::Decode(_))), "{joined:?}");
        assert!(lock(&ANALYZING).is_none());
        // The next request reads the file itself.
        assert_eq!(analyze_impl(&src, None, &|_, _| {}).unwrap().frames, 44_100);
    }

    #[test]
    fn a_tag_rewrite_keeps_the_playable_copy_and_the_analysis() {
        use crate::audio::tags::TagPatch;
        let _one = lock(&SERIAL);
        let (dir, allow, _db, src) = setup();
        let audios = crate::video_cache::VideoCache::audio(dir.path().join("copies"));
        let store = tempfile::tempdir().unwrap();
        audios.prepare(&src, &|_| {}).unwrap();
        analyze_impl(&src, Some(store.path()), &|_, _| {}).unwrap();
        let path = src.to_string_lossy().into_owned();
        let kept = Kept { audios: Some(&audios), waveforms: Some(store.path()) };
        let before = key(&src).unwrap();
        let out = write_audio_tags_impl(&allow, std::slice::from_ref(&path), &TagPatch { title: Some("New".into()), ..Default::default() }, kept).unwrap();
        assert!(out[0].error.is_none());
        let now = key(&src).unwrap();
        assert_ne!(now, before, "the file changed");
        assert!(audios.file_for(&src).unwrap().is_file(), "the copy serves the new version");
        assert!(recall_memory(&now).is_some() && recall_memory(&before).is_none());
        assert!(store.path().join(format!("{now}.bin")).is_file());
    }

    #[test]
    fn track_numbers_are_read_once_per_file_version() {
        use crate::audio::tags::{write_tags, TagPatch};
        let (dir, _allow, _db, src) = setup();
        let path = src.to_string_lossy().into_owned();
        write_tags(&src, &TagPatch { album: Some("One".into()), track: Some(3), ..Default::default() }).unwrap();
        let first = track_numbers(std::slice::from_ref(&path));
        assert_eq!(first, vec![Some(TrackNumber::new("\u{0}one", 1, 3))]);
        let md = fs::metadata(&src).unwrap();
        assert!(lock(track_cache()).contains(&(path.clone(), md.len(), crate::scan::modified_ms(&md))));
        // A changed file is read again.
        std::thread::sleep(Duration::from_millis(20));
        write_tags(&src, &TagPatch { track: Some(4), ..Default::default() }).unwrap();
        assert_eq!(track_numbers(&[path])[0].as_ref().map(|n| n.track), Some(4));
        drop(dir);
    }

    #[test]
    fn pruning_keeps_the_newest_waveforms() {
        let dir = tempfile::tempdir().unwrap();
        for (name, age) in [("old.bin", 3600), ("new.bin", 0)] {
            let p = dir.path().join(name);
            fs::write(&p, vec![0u8; 1000]).unwrap();
            let f = fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        fs::write(dir.path().join("x.part"), b"x").unwrap();
        prune_waveforms(dir.path(), 1500);
        let mut names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["new.bin"]);
    }
}
