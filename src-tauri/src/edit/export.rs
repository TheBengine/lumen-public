//! Saving edited images: one item to one new file ([`export_one`]) and a parallel queue with
//! progress, cancel and a decoded-pixel budget ([`ExportQueue`]).

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::geometry::geometry;
use super::encode::{default_format, default_quality, encode, output_extension, EncodeMeta, OutputFormat};
use super::lossless::{lossless_eligible, transform_jpeg, LosslessResult};
use super::metadata::{apply_mode, embed, patch_exif, read_meta, reset_xmp_orientation, rgb_icc, MetadataMode};
use super::output::{move_no_replace, numbered, target_path, validate_subfolder, write_atomic};
use super::recipe::Recipe;
use super::render::render;
use super::source::{content_ext, jxl_header, name_ext, webp_flags};
use crate::decode::{check_dimensions, decode_scaled, exif_orientation, has_eoi_after_scan_start};
use crate::error::MediaError;
use crate::fileops::recycle::{has_recycle_bin, recycle_all};

/// Decoded pixels allowed in flight across all workers.
pub const PIXEL_BUDGET: u64 = 600_000_000;
const MIN_QUALITY: u8 = 50;
/// The smallest output size (longer side) that can be asked for.
const MIN_EDGE: u32 = 16;
/// Quality for a JPEG that wanted the lossless path but is not MCU-aligned.
const REENCODE_QUALITY: u8 = 95;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportItem {
    pub path: String,
    pub recipe: Recipe,
    pub format: Option<OutputFormat>,
    pub quality: Option<u8>,
    /// Put the result in the original's place (the original goes to the Recycle Bin) instead of
    /// saving a copy in the subfolder.
    #[serde(default)]
    pub replace: bool,
    /// Scale the result down so its longer side is at most this many pixels (never up).
    #[serde(default)]
    pub max_edge: Option<u32>,
    /// What of the source's metadata the result keeps.
    #[serde(default)]
    pub metadata: MetadataMode,
    /// Lumen's own earlier copy of this image, still as Lumen wrote it: a copy save of the same
    /// format replaces it. Set by the backend only (`previous_copies`), never by the frontend.
    #[serde(skip)]
    pub previous_copy: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExportOutcome {
    pub output: String,
    pub lossless: bool,
    /// The lossless path was wanted but the size is not MCU-aligned: saved at quality 95.
    pub reencoded: bool,
    /// The result took the original's place; `output` is its path (the original's, or the
    /// original's name with the new format's extension, e.g. `photo.heic` -> `photo.jpg`).
    pub replaced: bool,
    /// A lossless crop's left or top edge moved out this far (px) to the JPEG's block grid.
    #[serde(rename = "edgeMoved")]
    pub edge_moved: u32,
    /// The source has 16 bits per channel and the result 8: edits are worked out on 8 bits.
    #[serde(rename = "depthReduced")]
    pub depth_reduced: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExportEvent {
    Progress { job: u64, path: String, done: usize, total: usize, result: Result<ExportOutcome, MediaError> },
    Finished { job: u64, cancelled: bool },
}

/// Renders `item` and saves it as a new file in `<source folder>\<subfolder>`. The source is only
/// read. JPEG rotate/flip-only edits take the lossless path when the size allows. The render uses
/// every core but one; the queue uses [`export_one_with`] to share them between its workers.
pub fn export_one(item: &ExportItem, subfolder: &str) -> Result<ExportOutcome, MediaError> {
    export_one_with(item, subfolder, super::available_threads())
}

/// [`export_one`] with the render and adjustments on up to `threads` threads.
pub fn export_one_with(item: &ExportItem, subfolder: &str, threads: usize) -> Result<ExportOutcome, MediaError> {
    let subfolder = validate_subfolder(subfolder)?;
    item.recipe.validate()?;
    let source = Path::new(&item.path);
    // The content decides what the source is (a WebP named .jpg is a WebP); the name only
    // decides the spelling of the output's extension.
    let ext = name_ext(source);
    let kind = content_ext(source);
    let format = match item.format {
        Some(f) => f,
        None => default_format(&kind).ok_or_else(|| MediaError::Unsupported(format!("cannot save edits of .{ext} files")))?,
    };
    // A lossless WebP stays lossless unless a quality was asked for.
    let format = if format == OutputFormat::Webp && item.quality.is_none() && kind == "webp" && webp_flags(source).is_ok_and(|f| f.lossless) {
        OutputFormat::WebpLossless
    } else {
        format
    };
    let mut quality = match item.quality {
        Some(q) if (MIN_QUALITY..=100).contains(&q) => q,
        Some(q) => return Err(MediaError::Unsupported(format!("quality {q} outside {MIN_QUALITY}-100"))),
        None => default_quality(format),
    };
    match fs::metadata(source) {
        Ok(md) if md.is_file() => {}
        Ok(_) => return Err(MediaError::NotFound(format!("{} is not a file", item.path))),
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(MediaError::NotFound(item.path.clone())),
        Err(e) => return Err(MediaError::from(e)),
    }
    let out_ext = output_extension(format, &ext);
    let replace_target = item.replace.then(|| in_place_target(source, &ext, out_ext));
    if let Some(target) = &replace_target {
        if target.as_path() != source && fs::symlink_metadata(target).is_ok() {
            return Err(MediaError::Unsupported(format!(
                "{} already exists; save a copy instead",
                target.file_name().unwrap_or_default().to_string_lossy()
            )));
        }
        if !has_recycle_bin(source) {
            return Err(MediaError::Unsupported(
                "this drive has no Recycle Bin to keep the original in; save a copy instead".to_string(),
            ));
        }
    }
    // Saving again replaces Lumen's own earlier copy (same format, untouched since): see
    // `previous_copy`. Originals are never replaced this way.
    let previous = item.previous_copy.as_deref().filter(|p| {
        replace_target.is_none()
            && p.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(out_ext))
            && has_recycle_bin(p)
    });
    let save = |bytes: &[u8], lossless: bool, reencoded: bool| {
        if let Some(target) = &replace_target {
            return save_in_place(source, target, bytes, lossless, reencoded);
        }
        if let Some(prev) = previous {
            match save_in_place(prev, prev, bytes, lossless, reencoded) {
                Ok(o) => return Ok(ExportOutcome { replaced: false, ..o }),
                // The old copy could not go to the Recycle Bin (in use, say): save a new one.
                Err(e) => eprintln!("lumen: could not replace the earlier copy {}: {e}; saving a new one", prev.display()),
            }
        }
        save(source, &subfolder, out_ext, bytes, lossless, reencoded)
    };
    let mut reencoded = false;
    let max_edge = item.max_edge.filter(|&e| e > 0);
    if max_edge.is_some_and(|e| e < MIN_EDGE) {
        return Err(MediaError::Unsupported(format!("the size must be at least {MIN_EDGE} pixels")));
    }
    // Resizing re-encodes: the lossless JPEG path only rotates and flips.
    if max_edge.is_none() && lossless_eligible(&item.recipe, &kind, format, item.quality.is_some()) {
        match lossless(source, &item.recipe, item.metadata)? {
            LosslessResult::Done { bytes, edge_moved } => return save(&bytes, true, false).map(|o| ExportOutcome { edge_moved, ..o }),
            LosslessResult::NotPerfect => {
                reencoded = true;
                quality = REENCODE_QUALITY;
            }
        }
    }
    // Read before saving: a save in the original's place puts the new image at this path.
    let depth_reduced = kind == "png" && png_is_16_bit(source);
    let bytes = render_and_encode(source, &item.recipe, max_edge, format, quality, item.metadata, threads)?;
    save(&bytes, false, reencoded).map(|o| ExportOutcome { depth_reduced, ..o })
}

/// A PNG with 16 bits per channel, from its header (`false` when it can't be read).
fn png_is_16_bit(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 25];
    let read = fs::File::open(path).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok() && head.starts_with(b"\x89PNG\r\n\x1a\n") && &head[12..16] == b"IHDR" && head[24] == 16
}

/// Where "Replace original" puts the result: the original's own path when the format keeps its
/// extension (in the original's spelling: `.JPG` stays `.JPG`, `.jpeg` stays `.jpeg`), else the
/// same name with the new extension (`photo.heic` -> `photo.jpg`).
fn in_place_target(source: &Path, ext: &str, out_ext: &str) -> std::path::PathBuf {
    if out_ext.eq_ignore_ascii_case(ext) {
        source.to_path_buf()
    } else {
        source.with_extension(out_ext)
    }
}

/// The source's long edge to decode for an output scaled to `max_edge`: enough that the rendered
/// result is still at least `max_edge` long (a JPEG then decodes DCT-scaled, at 1/2, 1/4 or 1/8).
/// `u32::MAX` (full size) when no size is set, the header cannot be read or nothing shrinks.
fn decode_target(source: &Path, recipe: &Recipe, max_edge: Option<u32>) -> u32 {
    let Some(edge) = max_edge else { return u32::MAX };
    let Some((w, h)) = header_size(source) else { return u32::MAX };
    // Orientation may swap the sides: take the larger output of both orders.
    let out_long = |w, h| {
        let g = geometry(recipe, w, h);
        g.width.max(g.height) as f64
    };
    let long = out_long(w, h).max(out_long(h, w));
    if long <= edge as f64 {
        return u32::MAX;
    }
    // Slack for rounding: a decode a few pixels short would end up below `edge`.
    let target = (w.max(h) as f64 * edge as f64 / long).ceil() as u32 + 8;
    if target >= w.max(h) {
        u32::MAX
    } else {
        target
    }
}

fn lossless(source: &Path, recipe: &Recipe, metadata: MetadataMode) -> Result<LosslessResult, MediaError> {
    let data = fs::read(source)?;
    // Same guards as the decode path: a half-copied file must fail, a huge one is refused.
    if !has_eoi_after_scan_start(&data) {
        return Err(MediaError::Decode(format!("jpeg: {} is truncated or empty", source.display())));
    }
    let header = turbojpeg::read_header(&data).map_err(|e| MediaError::Decode(format!("jpeg header of {}: {e}", source.display())))?;
    check_dimensions(header.width as u64, header.height as u64)?;
    transform_jpeg(&data, exif_orientation(&data), recipe, metadata)
}

fn render_and_encode(
    source: &Path,
    recipe: &Recipe,
    max_edge: Option<u32>,
    format: OutputFormat,
    quality: u8,
    metadata: MetadataMode,
    threads: usize,
) -> Result<Vec<u8>, MediaError> {
    let (img, _) = decode_scaled(source, decode_target(source, recipe, max_edge))?;
    let out = render(&img, recipe, threads)?;
    // The decoded source (about 100 MB for 24 MP) goes before the shrink, not after it.
    drop(img);
    let out = match max_edge {
        Some(edge) => crate::decode::shrink_to_fit(out, edge, fast_image_resize::FilterType::Lanczos3)?,
        None => out,
    };
    let (w, h) = out.dimensions();
    let mut meta = read_meta(source);
    meta.exif = meta.exif.take().and_then(|tiff| {
        let patched = patch_exif(&tiff, w, h);
        if patched.is_none() {
            eprintln!("lumen: malformed EXIF in {}; not copied to the edited file (nor the XMP)", source.display());
            meta.xmp = None;
        }
        patched
    });
    meta.xmp = meta.xmp.take().map(|x| reset_xmp_orientation(&x));
    apply_mode(&mut meta, metadata);
    let icc = meta.icc.as_deref().filter(|p| rgb_icc(p));
    if format == OutputFormat::Jxl && meta.icc.is_some() && icc.is_none() {
        eprintln!("lumen: non-RGB ICC profile of {} not copied", source.display());
    }
    let bytes = encode(&out, format, quality, &EncodeMeta { exif: meta.exif.as_deref(), icc, threads })?;
    // JXL took its metadata at encode time; embed returns it (and BMP) unchanged.
    embed(bytes, format, &meta)
}

fn save(source: &Path, subfolder: &str, ext: &str, bytes: &[u8], lossless: bool, reencoded: bool) -> Result<ExportOutcome, MediaError> {
    let target = target_path(source, subfolder, ext);
    let dir = target.parent().unwrap_or_else(|| Path::new(""));
    let written = write_atomic(dir, &target, bytes)?;
    Ok(ExportOutcome { output: written.to_string_lossy().into_owned(), lossless, reencoded, replaced: false, edge_moved: 0, depth_reduced: false })
}

/// Puts `bytes` in `source`'s place. The new file is first written in full next to the original
/// (as `<name>.lumen-new.<ext>`), then the original goes to the Recycle Bin, then the new file
/// takes its name. Nothing is ever overwritten: if the last step fails, the original is in the
/// Recycle Bin and the edited image keeps its `.lumen-new` name (the error says so).
fn save_in_place(source: &Path, target: &Path, bytes: &[u8], lossless: bool, reencoded: bool) -> Result<ExportOutcome, MediaError> {
    let dir = source.parent().unwrap_or_else(|| Path::new(""));
    let ext = target.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let mut stem = source.file_stem().unwrap_or_default().to_os_string();
    stem.push(".lumen-new");
    let staged = write_atomic(dir, &dir.join(numbered(&stem, 1, &ext)), bytes)?;
    if let Err(e) = recycle_all(&[source.to_path_buf()]) {
        if let Err(rm) = fs::remove_file(&staged) {
            eprintln!("lumen: could not remove {}: {rm}", staged.display());
        }
        return Err(e);
    }
    move_no_replace(&staged, target).map_err(|e| {
        MediaError::Io(format!(
            "the original is in the Recycle Bin and the edited image is saved as {}: {e}",
            staged.display()
        ))
    })?;
    Ok(ExportOutcome { output: target.to_string_lossy().into_owned(), lossless, reencoded, replaced: true, edge_moved: 0, depth_reduced: false })
}

/// Budget weight of an item: source pixels plus output pixels, from the header only (no decode).
/// The output size comes from the recipe's geometry on the header size, taken in both orders
/// because EXIF orientation 5–8 (applied by `decode_full`) swaps width and height. `None` when
/// the header or the recipe is unusable; the queue then reserves the whole budget (the item runs
/// alone) and `export_one` reports the actual error.
fn item_weight(item: &ExportItem) -> Option<u64> {
    let (w, h) = header_size(Path::new(&item.path))?;
    item.recipe.validate().ok()?;
    let out = |w, h| {
        let g = geometry(&item.recipe, w, h);
        g.width as u64 * g.height as u64
    };
    Some((w as u64 * h as u64).saturating_add(out(w, h).max(out(h, w))))
}

/// Image size from the file header only, for the format the content says it is.
pub(crate) fn header_size(path: &Path) -> Option<(u32, u32)> {
    // The content decides (a WebP named .png), as for thumbnails; RAW files by their extension.
    let read = |f| {
        let mut r = image::ImageReader::open(path).ok()?;
        r.set_format(f);
        r.into_dimensions().ok()
    };
    let (w, h) = match crate::image_header::format_of(path).ok()? {
        "jpg" => read(image::ImageFormat::Jpeg)?,
        "png" => read(image::ImageFormat::Png)?,
        "webp" => read(image::ImageFormat::WebP)?,
        "gif" => read(image::ImageFormat::Gif)?,
        "bmp" => read(image::ImageFormat::Bmp)?,
        "jxl" => jxl_header(path).map(|h| (h.width, h.height)).ok()?,
        "heic" | "avif" | "tif" => crate::wic::dimensions(path).ok()?,
        // The sensor's size through Windows' camera codec, else the embedded preview's.
        "raw" => crate::wic::dimensions(path).or_else(|_| crate::raw_preview::header(path).map(|(w, h, _)| (w, h))).ok()?,
        _ => return None,
    };
    Some((w, h))
}

type SizeFn = dyn Fn(&ExportItem) -> Option<u64> + Send + Sync;
/// `(item, subfolder, render threads)`.
type RunFn = dyn Fn(&ExportItem, &str, usize) -> Result<ExportOutcome, MediaError> + Send + Sync;
type EventFn = dyn Fn(ExportEvent) + Send + Sync;

struct Job {
    id: u64,
    items: Vec<ExportItem>,
    subfolder: String,
    on_event: Box<EventFn>,
    cancelled: AtomicBool,
    /// Items queued or running. Whoever takes it to 0 sends `Finished`, after every `Progress`.
    outstanding: AtomicUsize,
    /// Items reported; held while sending `Progress` so `done` arrives in order.
    done: Mutex<usize>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<(Arc<Job>, usize)>,
    /// Unfinished jobs, for `cancel`.
    jobs: HashMap<u64, Arc<Job>>,
    /// Pixels reserved by running items.
    in_flight: u64,
    /// Items running now.
    running: usize,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    /// Render threads shared by the running items (every core but one).
    threads: usize,
    workers: usize,
    /// Signals new work, freed budget, cancel and shutdown.
    cv: Condvar,
    size: Box<SizeFn>,
    run: Box<RunFn>,
}

/// Exports on a fixed pool of OS threads. Jobs are served in start order; within a job items are
/// taken in order, each first reserving its decoded pixel count against [`PIXEL_BUDGET`].
pub struct ExportQueue {
    shared: Arc<Shared>,
    next_job: AtomicU64,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl ExportQueue {
    /// `workers` threads; the caller passes `max(1, cores − 1)`.
    pub fn new(workers: usize) -> ExportQueue {
        ExportQueue::build(
            workers,
            super::available_threads(),
            Box::new(item_weight),
            Box::new(export_one_with),
        )
    }

    fn build(workers: usize, threads: usize, size: Box<SizeFn>, run: Box<RunFn>) -> ExportQueue {
        let workers = workers.max(1);
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            threads: threads.max(1),
            workers,
            cv: Condvar::new(),
            size,
            run,
        });
        let workers = (0..workers)
            .map(|_| {
                let shared = shared.clone();
                std::thread::spawn(move || worker_loop(&shared))
            })
            .collect();
        ExportQueue { shared, next_job: AtomicU64::new(1), workers }
    }

    /// Test hook: fake pixel counts and a fake `export_one`; 8 render threads to share.
    #[cfg(test)]
    fn with_hooks(
        workers: usize,
        size: impl Fn(&ExportItem) -> Option<u64> + Send + Sync + 'static,
        run: impl Fn(&ExportItem, &str) -> Result<ExportOutcome, MediaError> + Send + Sync + 'static,
    ) -> ExportQueue {
        ExportQueue::build(workers, 8, Box::new(size), Box::new(move |it: &ExportItem, sub: &str, _| run(it, sub)))
    }

    #[cfg(test)]
    fn with_threads_hook(
        workers: usize,
        threads: usize,
        run: impl Fn(&ExportItem, &str, usize) -> Result<ExportOutcome, MediaError> + Send + Sync + 'static,
    ) -> ExportQueue {
        ExportQueue::build(workers, threads, Box::new(|_: &ExportItem| Some(1)), Box::new(run))
    }

    /// Queues `items`; returns the job id. Events: one `Progress` per item that ran, then exactly
    /// one `Finished` (an empty job finishes at once, before this returns).
    pub fn start(&self, items: Vec<ExportItem>, subfolder: String, on_event: impl Fn(ExportEvent) + Send + Sync + 'static) -> u64 {
        let id = self.next_job.fetch_add(1, Ordering::Relaxed);
        let n = items.len();
        let job = Arc::new(Job {
            id,
            items,
            subfolder,
            on_event: Box::new(on_event),
            cancelled: AtomicBool::new(false),
            outstanding: AtomicUsize::new(n),
            done: Mutex::new(0),
        });
        if n == 0 {
            emit(&job, ExportEvent::Finished { job: id, cancelled: false });
            return id;
        }
        let mut st = lock(&self.shared.state);
        st.jobs.insert(id, job.clone());
        st.queue.extend((0..n).map(|i| (job.clone(), i)));
        drop(st);
        self.shared.cv.notify_all();
        id
    }

    /// Skips the job's items that have not started; running ones finish. Unknown or finished
    /// jobs are ignored.
    pub fn cancel(&self, job: u64) {
        cancel_job(&self.shared, job);
    }

    /// Photos queued or being saved now, over every unfinished job (asked before the window closes).
    pub fn pending(&self) -> usize {
        lock(&self.shared.state).jobs.values().map(|j| j.outstanding.load(Ordering::Acquire)).sum()
    }

    /// Cancels every job: queued items are skipped, running ones finish their file.
    pub fn cancel_all(&self) {
        let ids: Vec<u64> = lock(&self.shared.state).jobs.keys().copied().collect();
        for id in ids {
            cancel_job(&self.shared, id);
        }
    }
}

/// Stops the workers after their current item (app exit). Unstarted items are dropped and their
/// jobs get no `Finished`.
impl Drop for ExportQueue {
    fn drop(&mut self) {
        lock(&self.shared.state).shutdown = true;
        self.shared.cv.notify_all();
        for h in self.workers.drain(..) {
            if h.join().is_err() {
                eprintln!("lumen: export worker panicked");
            }
        }
    }
}

/// Locks, recovering the data if another thread panicked while holding it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Render threads for an item starting now: the shared threads split over the items that run, or
/// are about to run, beside it. `running` includes this item, `queued` is what waits behind it.
/// An item that runs alone (whole budget) gets them all.
fn item_threads(threads: usize, workers: usize, running: usize, queued: usize, alone: bool) -> usize {
    if alone {
        return threads.max(1);
    }
    let busy = running.saturating_add(queued).clamp(1, workers.max(1));
    (threads / busy).max(1)
}

fn wait<'a>(cv: &Condvar, g: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
    cv.wait(g).unwrap_or_else(|e| e.into_inner())
}

/// Calls the listener; a panicking listener is logged and must not take the worker down.
fn emit(job: &Job, event: ExportEvent) {
    if catch_unwind(AssertUnwindSafe(|| (job.on_event)(event))).is_err() {
        eprintln!("lumen: export event listener panicked (job {})", job.id);
    }
}

fn cancel_job(shared: &Shared, id: u64) {
    let (job, removed) = {
        let mut st = lock(&shared.state);
        let Some(job) = st.jobs.get(&id).cloned() else { return };
        job.cancelled.store(true, Ordering::SeqCst);
        let before = st.queue.len();
        st.queue.retain(|(j, _)| j.id != id);
        (job, before - st.queue.len())
    };
    // Workers waiting for budget with an item of this job re-check and skip it.
    shared.cv.notify_all();
    settle(shared, &job, removed);
}

/// Marks `n` items of `job` as no longer outstanding; the last one sends `Finished`. A caller
/// that is itself handling an item (inside a `Progress` listener, or the DiskFull path) still
/// holds that item, so it never reaches 0 here and never re-enters a lock it holds.
fn settle(shared: &Shared, job: &Job, n: usize) {
    if n == 0 || job.outstanding.fetch_sub(n, Ordering::AcqRel) != n {
        return;
    }
    lock(&shared.state).jobs.remove(&job.id);
    emit(job, ExportEvent::Finished { job: job.id, cancelled: job.cancelled.load(Ordering::SeqCst) });
}

fn worker_loop(shared: &Shared) {
    loop {
        let (job, index) = {
            let mut st = lock(&shared.state);
            loop {
                if st.shutdown {
                    return;
                }
                if let Some(task) = st.queue.pop_front() {
                    break task;
                }
                st = wait(&shared.cv, st);
            }
        };
        let item = &job.items[index];
        // Header read outside the lock, on a user file: a panicking parser must not kill the
        // worker while it holds an unsettled item, so a panic counts as an unknown size. Over the
        // budget (or unknown) counts as the whole budget, so the item waits for an empty pipeline
        // and nothing else starts beside it; `export_one` then reports its own error.
        let size = catch_unwind(AssertUnwindSafe(|| (shared.size)(item))).unwrap_or_else(|_| {
            eprintln!("lumen: reading the size of {} panicked; exporting it alone", item.path);
            None
        });
        let need = size.unwrap_or(PIXEL_BUDGET).min(PIXEL_BUDGET);
        let threads = {
            let mut st = lock(&shared.state);
            loop {
                if st.shutdown {
                    return;
                }
                if job.cancelled.load(Ordering::SeqCst) {
                    break None;
                }
                if st.in_flight == 0 || st.in_flight + need <= PIXEL_BUDGET {
                    st.in_flight += need;
                    st.running += 1;
                    // Nested pools: each running item's render spawns its own scoped threads, so
                    // the queue splits the cores instead of giving every item all of them.
                    break Some(item_threads(shared.threads, shared.workers, st.running, st.queue.len(), need >= PIXEL_BUDGET));
                }
                st = wait(&shared.cv, st);
            }
        };
        let Some(threads) = threads else {
            settle(shared, &job, 1);
            continue;
        };
        let result = catch_unwind(AssertUnwindSafe(|| (shared.run)(item, &job.subfolder, threads)))
            .unwrap_or_else(|_| Err(MediaError::Decode(format!("export of {} panicked", item.path))));
        {
            let mut st = lock(&shared.state);
            st.in_flight -= need;
            st.running -= 1;
        }
        shared.cv.notify_all();
        if result == Err(MediaError::DiskFull) {
            eprintln!("lumen: disk full while saving {}; cancelling the rest of job {}", item.path, job.id);
            cancel_job(shared, job.id);
        }
        {
            let mut done = lock(&job.done);
            *done += 1;
            let event = ExportEvent::Progress { job: job.id, path: item.path.clone(), done: *done, total: job.items.len(), result };
            emit(&job, event);
        }
        settle(shared, &job, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::encode::{encode, EncodeMeta};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    const T: Duration = Duration::from_secs(30);

    fn write_png(path: &Path, w: u32, h: u32) {
        image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 7) as u8, (y * 5) as u8, 90, 255])).save(path).unwrap();
    }

    fn write_jpeg(path: &Path, w: u32, h: u32) {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 3) as u8, (y * 2) as u8, 128, 255]));
        std::fs::write(path, encode(&img, OutputFormat::Jpeg, 90, &EncodeMeta::default()).unwrap()).unwrap();
    }

    fn item(path: &Path) -> ExportItem {
        ExportItem { path: path.to_string_lossy().into_owned(), recipe: Recipe::default(), format: None, quality: None, replace: false, max_edge: None, metadata: Default::default(), previous_copy: None }
    }

    fn brighter(path: &Path) -> ExportItem {
        ExportItem { recipe: Recipe { brightness: 0.2, ..Recipe::default() }, ..item(path) }
    }

    fn fake(i: usize) -> ExportItem {
        item(&PathBuf::from(format!("C:\\fake\\{i}.jpg")))
    }

    fn ok_outcome(item: &ExportItem) -> Result<ExportOutcome, MediaError> {
        Ok(ExportOutcome { output: item.path.clone(), lossless: false, reencoded: false, replaced: false, edge_moved: 0, depth_reduced: false })
    }

    /// Starts a job and collects its events up to and including `Finished`.
    fn run_job(q: &ExportQueue, items: Vec<ExportItem>, sub: &str) -> (u64, Vec<ExportEvent>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let job = q.start(items, sub.to_string(), move |e| tx.lock().unwrap().send(e).unwrap());
        let mut events = Vec::new();
        loop {
            let e = rx.recv_timeout(T).unwrap();
            let fin = matches!(e, ExportEvent::Finished { .. });
            events.push(e);
            if fin {
                break;
            }
        }
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err(), "event after Finished");
        (job, events)
    }

    fn results(events: &[ExportEvent]) -> Vec<&Result<ExportOutcome, MediaError>> {
        events
            .iter()
            .filter_map(|e| match e {
                ExportEvent::Progress { result, .. } => Some(result),
                ExportEvent::Finished { .. } => None,
            })
            .collect()
    }

    #[test]
    fn export_writes_into_unicode_folder() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Ferie #2 æøå 100%");
        std::fs::create_dir(&dir).unwrap();
        let src = dir.join("x.png");
        write_png(&src, 40, 30);
        let before = std::fs::read(&src).unwrap();
        let out = export_one(&brighter(&src), "Redigeret").unwrap();
        assert_eq!(PathBuf::from(&out.output), dir.join("Redigeret").join("x.png"));
        assert!(!out.lossless && !out.reencoded);
        assert_eq!(image::open(&out.output).unwrap().into_rgba8().dimensions(), (40, 30));
        assert_eq!(std::fs::read(&src).unwrap(), before);
    }

    #[test]
    fn export_item_reads_the_apps_field_names() {
        let it: ExportItem = serde_json::from_value(serde_json::json!({
            "path": "C:/a.jpg", "recipe": Recipe::default(), "maxEdge": 1920, "replace": true
        }))
        .unwrap();
        assert_eq!((it.max_edge, it.replace, it.format, it.quality), (Some(1920), true, None, None));
    }

    #[test]
    fn max_edge_scales_down_but_never_up() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.jpg");
        write_jpeg(&src, 400, 300);
        let rot = Recipe { rotate: 90, ..Recipe::default() };
        let out = export_one(&ExportItem { recipe: rot.clone(), max_edge: Some(200), ..item(&src) }, "Out").unwrap();
        assert_eq!(image::image_dimensions(&out.output).unwrap(), (150, 200));
        assert!(!out.lossless, "resizing is not lossless");
        let big = export_one(&ExportItem { recipe: rot, max_edge: Some(4000), ..item(&src) }, "Out").unwrap();
        assert_eq!(image::image_dimensions(&big.output).unwrap(), (300, 400));
        assert!(matches!(export_one(&ExportItem { max_edge: Some(8), ..brighter(&src) }, "Out"), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn saving_again_replaces_the_earlier_copy_of_the_same_format() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.png");
        write_png(&src, 40, 20);
        let first = export_one(&brighter(&src), "R").unwrap();
        let first_path = std::path::PathBuf::from(&first.output);
        let first_bytes = std::fs::read(&first_path).unwrap();
        // The backend found the earlier copy untouched: the new save takes its place.
        let again = ExportItem { recipe: Recipe { brightness: -0.3, ..Recipe::default() }, previous_copy: Some(first_path.clone()), ..item(&src) };
        let second = export_one(&again, "R").unwrap();
        assert_eq!(second.output, first.output);
        assert!(!second.replaced, "a copy, not the original");
        assert_ne!(std::fs::read(&first_path).unwrap(), first_bytes);
        let names: Vec<_> = std::fs::read_dir(dir.path().join("R")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.png")]);
        // Another format: a new file next to it; the earlier copy stays.
        let jpeg = ExportItem { format: Some(OutputFormat::Jpeg), ..again };
        let third = export_one(&jpeg, "R").unwrap();
        assert!(third.output.ends_with("a.jpg"), "{}", third.output);
        assert!(first_path.exists());
        // An earlier copy that is gone: numbered as usual.
        std::fs::remove_file(&first_path).unwrap();
        let gone = ExportItem { previous_copy: Some(first_path.clone()), ..brighter(&src) };
        assert_eq!(export_one(&gone, "R").unwrap().output, first.output);
    }

    #[test]
    fn replace_puts_the_result_in_the_originals_place() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.png");
        write_png(&src, 40, 20);
        let before = std::fs::read(&src).unwrap();
        let crop = Recipe { crop: crate::edit::recipe::Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }, ..Recipe::default() };
        let out = export_one(&ExportItem { recipe: crop, replace: true, ..item(&src) }, "Redigeret").unwrap();
        assert!(out.replaced);
        assert_eq!(Path::new(&out.output), src);
        assert_ne!(std::fs::read(&src).unwrap(), before);
        assert_eq!(image::image_dimensions(&src).unwrap(), (20, 20));
        // Nothing else appeared: no subfolder, no staged or temp file left behind.
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.png")]);
    }

    #[test]
    fn replace_with_a_new_format_takes_the_new_extension() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.avif");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sample.avif");
        std::fs::copy(fixture, &src).unwrap();
        let out = export_one(&ExportItem { replace: true, ..brighter(&src) }, "Redigeret").unwrap();
        assert!(out.replaced);
        assert_eq!(Path::new(&out.output), dir.path().join("a.jpg"));
        assert!(!src.exists(), "the original went to the Recycle Bin");
        assert_eq!(&std::fs::read(&out.output).unwrap()[..2], &[0xFF, 0xD8]);
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.jpg")]);
    }

    #[test]
    fn replace_refuses_when_the_new_name_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.png");
        write_png(&src, 40, 20);
        std::fs::write(dir.path().join("a.jpg"), b"someone else").unwrap();
        let before = std::fs::read(&src).unwrap();
        let it = ExportItem { format: Some(OutputFormat::Jpeg), replace: true, ..brighter(&src) };
        match export_one(&it, "Redigeret") {
            Err(MediaError::Unsupported(m)) => assert!(m.contains("a.jpg already exists"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read(&src).unwrap(), before);
        assert_eq!(std::fs::read(dir.path().join("a.jpg")).unwrap(), b"someone else");
    }

    #[test]
    fn replace_keeps_the_spelling_of_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("b.JPEG");
        write_jpeg(&src, 40, 30);
        let out = export_one(&ExportItem { replace: true, ..brighter(&src) }, "R").unwrap();
        assert_eq!(Path::new(&out.output), src);
    }

    #[test]
    fn content_decides_the_format_not_the_name() {
        let dir = tempfile::tempdir().unwrap();
        // A WebP called .jpg: its size is read, a rotate is not sent to the JPEG lossless path,
        // and the copy is a .webp.
        let img = image::RgbaImage::from_fn(64, 48, |x, y| image::Rgba([(x * 3) as u8, (y * 5) as u8, 70, 255]));
        let src = dir.path().join("web.jpg");
        std::fs::write(&src, encode(&img, OutputFormat::Webp, 90, &EncodeMeta::default()).unwrap()).unwrap();
        assert_eq!(header_size(&src), Some((64, 48)));
        let rot = ExportItem { recipe: Recipe { rotate: 90, ..Recipe::default() }, ..item(&src) };
        let out = export_one(&rot, "R").unwrap();
        assert!(!out.lossless);
        assert!(out.output.ends_with("web.webp"), "{}", out.output);
        assert_eq!(image::image_dimensions(&out.output).unwrap(), (48, 64));
    }

    #[test]
    fn lossless_webp_stays_lossless() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_fn(30, 20, |x, y| image::Rgba([(x * 8) as u8, (y * 12) as u8, ((x ^ y) * 9) as u8, 255]));
        let src = dir.path().join("shot.webp");
        std::fs::write(&src, encode(&img, OutputFormat::WebpLossless, 100, &EncodeMeta::default()).unwrap()).unwrap();
        let rot = ExportItem { recipe: Recipe { rotate: 180, ..Recipe::default() }, ..item(&src) };
        let out = export_one(&rot, "R").unwrap();
        assert!(super::super::source::webp_flags(Path::new(&out.output)).unwrap().lossless);
        let back = image::open(&out.output).unwrap().into_rgba8();
        assert_eq!(back, image::imageops::rotate180(&img));
        // A quality asks for lossy.
        let q = export_one(&ExportItem { quality: Some(80), ..rot }, "R").unwrap();
        assert!(!super::super::source::webp_flags(Path::new(&q.output)).unwrap().lossless);
    }

    #[test]
    fn scaled_decode_still_reaches_the_size() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("big.jpg");
        write_jpeg(&src, 1600, 1200);
        let r = Recipe { crop: crate::edit::recipe::Rect { x: 0.1, y: 0.1, w: 0.5, h: 0.5 }, ..Recipe::default() };
        // Crop 800x600 of 1600x1200 to a 300 px long side: a 1/2 decode (800 long) is enough.
        let t = decode_target(&src, &r, Some(300));
        assert!((600..1600).contains(&t), "{t}");
        let out = export_one(&ExportItem { recipe: r.clone(), max_edge: Some(300), ..item(&src) }, "R").unwrap();
        assert_eq!(image::image_dimensions(&out.output).unwrap(), (300, 225));
        assert_eq!(decode_target(&src, &r, None), u32::MAX);
        assert_eq!(decode_target(&src, &r, Some(5000)), u32::MAX);
    }

    #[test]
    fn export_heic_like_ext_goes_to_jpg() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("sample.avif");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sample.avif");
        std::fs::copy(fixture, &src).unwrap();
        let out = export_one(&brighter(&src), "Redigeret").unwrap();
        assert!(out.output.ends_with(".jpg"), "{}", out.output);
        let bytes = std::fs::read(&out.output).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn never_overwrites_previous_output() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("x.png");
        write_png(&src, 20, 20);
        let a = export_one(&brighter(&src), "Redigeret").unwrap();
        let b = export_one(&brighter(&src), "Redigeret").unwrap();
        assert_ne!(a.output, b.output);
        assert!(b.output.ends_with("x (2).png"), "{}", b.output);
        assert!(Path::new(&a.output).is_file() && Path::new(&b.output).is_file());
    }

    /// A JPEG with XMP `tiff:Orientation="6"` and, if given, this EXIF (raw TIFF).
    fn write_jpeg_with_xmp(path: &Path, w: u32, h: u32, exif: Option<&[u8]>) {
        use super::super::metadata::SourceMeta;
        write_jpeg(path, w, h);
        let meta = SourceMeta {
            exif: exif.map(<[u8]>::to_vec),
            xmp: Some(br#"<rdf:Description tiff:Orientation="6"/>"#.to_vec()),
            icc: None,
        };
        let bytes = std::fs::read(path).unwrap();
        std::fs::write(path, super::super::metadata::embed(bytes, OutputFormat::Jpeg, &meta).unwrap()).unwrap();
    }

    fn xmp_of(path: &str) -> Option<Vec<u8>> {
        read_meta(Path::new(path)).xmp
    }

    #[test]
    fn saves_without_location_or_without_metadata() {
        use super::super::metadata::{tests::gps_tiff, SourceMeta};
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("trip.jpg");
        write_jpeg(&src, 64, 48);
        let meta = SourceMeta { exif: Some(gps_tiff(true)), xmp: None, icc: None };
        let bytes = std::fs::read(&src).unwrap();
        std::fs::write(&src, super::super::metadata::embed(bytes, OutputFormat::Jpeg, &meta).unwrap()).unwrap();
        let gps = |p: &str| {
            let f = std::fs::File::open(p).unwrap();
            exif::Reader::new()
                .read_from_container(&mut std::io::BufReader::new(f))
                .ok()
                .map(|e| e.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY).is_some())
        };
        assert_eq!(gps(&src.to_string_lossy()), Some(true));
        let rotated = Recipe { rotate: 90, ..Recipe::default() };
        for (recipe, lossless) in [(Recipe { brightness: 0.2, ..Recipe::default() }, false), (rotated, true)] {
            let keep = export_one(&ExportItem { recipe: recipe.clone(), ..item(&src) }, "R").unwrap();
            assert_eq!((keep.lossless, gps(&keep.output)), (lossless, Some(true)));
            let no_loc = export_one(&ExportItem { recipe: recipe.clone(), metadata: MetadataMode::NoLocation, ..item(&src) }, "R").unwrap();
            assert_eq!((no_loc.lossless, gps(&no_loc.output)), (lossless, Some(false)), "date and the rest stay");
            let none = export_one(&ExportItem { recipe, metadata: MetadataMode::None, ..item(&src) }, "R").unwrap();
            assert_eq!((none.lossless, gps(&none.output)), (lossless, None), "no EXIF at all");
        }
        // Old queued items (no field) keep everything.
        let old: ExportItem = serde_json::from_str(r#"{"path":"a.jpg","recipe":{},"format":null,"quality":null}"#).unwrap();
        assert_eq!(old.metadata, MetadataMode::Keep);
    }

    #[test]
    fn xmp_orientation_is_reset_and_dropped_with_bad_exif() {
        let dir = tempfile::tempdir().unwrap();
        let reset = br#"<rdf:Description tiff:Orientation="1"/>"#.to_vec();
        // Render path, no EXIF: XMP kept with orientation 1.
        let a = dir.path().join("a.jpg");
        write_jpeg_with_xmp(&a, 40, 30, None);
        assert!(xmp_of(&a.to_string_lossy()).is_some_and(|x| x != reset));
        let out = export_one(&brighter(&a), "R").unwrap();
        assert_eq!(xmp_of(&out.output), Some(reset.clone()));
        // Lossless path (MCU-aligned rotate): the copied XMP is fixed too.
        let b = dir.path().join("b.jpg");
        write_jpeg_with_xmp(&b, 64, 48, None);
        let rot = ExportItem { recipe: Recipe { rotate: 90, ..Recipe::default() }, ..item(&b) };
        let out = export_one(&rot, "R").unwrap();
        assert!(out.lossless);
        assert_eq!(xmp_of(&out.output), Some(reset));
        // EXIF that cannot be patched (orientation is not a SHORT) is dropped, and the XMP with it.
        let mut bad = b"II*\0\x08\0\0\0\x01\0".to_vec();
        bad.extend_from_slice(&[0x12, 0x01, 4, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        let c = dir.path().join("c.jpg");
        write_jpeg_with_xmp(&c, 40, 30, Some(&bad));
        assert!(read_meta(&c).exif.is_some());
        let out = export_one(&brighter(&c), "R").unwrap();
        let meta = read_meta(Path::new(&out.output));
        assert!(meta.exif.is_none() && meta.xmp.is_none(), "{meta:?}");
    }

    #[test]
    fn jpeg_rotate_is_lossless_or_reencoded() {
        let dir = tempfile::tempdir().unwrap();
        let aligned = dir.path().join("a.jpeg");
        write_jpeg(&aligned, 64, 48);
        let odd = dir.path().join("b.jpg");
        write_jpeg(&odd, 65, 49);
        let rot = |p: &Path| ExportItem { recipe: Recipe { rotate: 90, ..Recipe::default() }, ..item(p) };
        let a = export_one(&rot(&aligned), "Redigeret").unwrap();
        assert!(a.lossless && !a.reencoded, "{a:?}");
        assert!(a.output.ends_with("a.jpeg"), "keeps the .jpeg spelling: {}", a.output);
        let b = export_one(&rot(&odd), "Redigeret").unwrap();
        assert!(!b.lossless && b.reencoded, "{b:?}");
        assert_eq!(image::open(&b.output).unwrap().into_rgba8().dimensions(), (49, 65));
        // An explicit quality asks for a re-encode, not the lossless path.
        let q = export_one(&ExportItem { quality: Some(80), ..rot(&aligned) }, "Redigeret").unwrap();
        assert!(!q.lossless && !q.reencoded, "{q:?}");
    }

    #[test]
    fn format_override_and_bad_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("x.png");
        write_png(&src, 10, 10);
        let webp = export_one(&ExportItem { format: Some(OutputFormat::Webp), quality: Some(50), ..brighter(&src) }, "Out").unwrap();
        assert!(webp.output.ends_with("x.webp"), "{}", webp.output);
        for q in [49u8, 101] {
            let e = export_one(&ExportItem { quality: Some(q), ..brighter(&src) }, "Out").unwrap_err();
            assert!(matches!(e, MediaError::Unsupported(_)), "{e:?}");
        }
        assert!(matches!(export_one(&brighter(&src), ".."), Err(MediaError::Unsupported(_))));
        let tif = dir.path().join("x.tif");
        std::fs::write(&tif, b"II*\0").unwrap();
        assert!(matches!(export_one(&item(&tif), "Out"), Err(MediaError::Unsupported(_))));
        let missing = export_one(&item(&dir.path().join("gone.png")), "Out").unwrap_err();
        assert!(matches!(missing, MediaError::NotFound(_)), "{missing:?}");
    }

    #[test]
    fn missing_file_fails_others_continue() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..3).map(|i| dir.path().join(format!("{i}.png"))).collect();
        paths.iter().for_each(|p| write_png(p, 16, 16));
        std::fs::remove_file(&paths[1]).unwrap();
        let q = ExportQueue::new(2);
        let (job, events) = run_job(&q, paths.iter().map(|p| brighter(p)).collect(), "Redigeret");
        let res = results(&events);
        assert_eq!(res.len(), 3);
        assert_eq!(res.iter().filter(|r| r.is_ok()).count(), 2);
        assert!(res.iter().any(|r| matches!(r, Err(MediaError::NotFound(_)))), "{res:?}");
        let dones: Vec<usize> = events
            .iter()
            .filter_map(|e| match e {
                ExportEvent::Progress { done, total, job: j, .. } => {
                    assert_eq!((*total, *j), (3, job));
                    Some(*done)
                }
                _ => None,
            })
            .collect();
        assert_eq!(dones, vec![1, 2, 3]);
        assert_eq!(events.last(), Some(&ExportEvent::Finished { job, cancelled: false }));
        assert!(dir.path().join("Redigeret").join("0.png").is_file());
        assert!(dir.path().join("Redigeret").join("2.png").is_file());
    }

    /// A `run` hook that sleeps and records the peak number of concurrent calls.
    fn tracking_run(sleep_ms: u64) -> (Arc<AtomicUsize>, impl Fn(&ExportItem, &str) -> Result<ExportOutcome, MediaError>) {
        let now = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let p = peak.clone();
        let run = move |it: &ExportItem, _: &str| {
            let n = now.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(sleep_ms));
            now.fetch_sub(1, Ordering::SeqCst);
            ok_outcome(it)
        };
        (peak, run)
    }

    #[test]
    fn pixel_budget_limits_concurrency() {
        let (peak, run) = tracking_run(40);
        let q = ExportQueue::with_hooks(4, |_| Some(400_000_000), run);
        let (_, events) = run_job(&q, (0..6).map(fake).collect(), "R");
        assert_eq!(results(&events).len(), 6);
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        // Over the budget, or of unknown size: runs alone too.
        let (peak, run) = tracking_run(40);
        let q = ExportQueue::with_hooks(4, |it| if it.path.contains('3') { None } else { Some(900_000_000) }, run);
        run_job(&q, (0..6).map(fake).collect(), "R");
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        // Small items share the budget.
        // Each waits for a second one beside it, however late a busy computer starts the threads.
        let peak = Arc::new(AtomicUsize::new(0));
        let (now, p) = (AtomicUsize::new(0), peak.clone());
        let q = ExportQueue::with_hooks(4, |_| Some(100_000_000), move |it: &ExportItem, _: &str| {
            p.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while p.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            now.fetch_sub(1, Ordering::SeqCst);
            ok_outcome(it)
        });
        run_job(&q, (0..8).map(fake).collect(), "R");
        assert!(peak.load(Ordering::SeqCst) >= 2, "peak {}", peak.load(Ordering::SeqCst));
    }

    #[test]
    fn cancel_skips_unstarted() {
        let (_, run) = tracking_run(30);
        let q = Arc::new(ExportQueue::with_hooks(2, |_| Some(1), run));
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let job = q.start((0..20).map(fake).collect(), "R".into(), move |e| tx.lock().unwrap().send(e).unwrap());
        let first = rx.recv_timeout(T).unwrap();
        assert!(matches!(first, ExportEvent::Progress { done: 1, .. }), "{first:?}");
        q.cancel(job);
        let mut events = vec![first];
        loop {
            let e = rx.recv_timeout(T).unwrap();
            let fin = matches!(e, ExportEvent::Finished { .. });
            events.push(e);
            if fin {
                break;
            }
        }
        assert_eq!(events.last(), Some(&ExportEvent::Finished { job, cancelled: true }));
        let done = results(&events).len();
        assert!(done < 20, "{done} items ran");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        // The queue still serves the next job, and cancelling a finished job is a no-op.
        q.cancel(job);
        let (_, events) = run_job(&q, (0..3).map(fake).collect(), "R");
        assert_eq!(results(&events).len(), 3);
    }

    #[test]
    fn pending_counts_unfinished_items_and_cancel_all_skips_the_queued_ones() {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let g = gate.clone();
        let q = ExportQueue::with_hooks(1, |_| Some(1), move |it: &ExportItem, _: &str| {
            drop(g.lock().unwrap());
            ok_outcome(it)
        });
        assert_eq!(q.pending(), 0);
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        q.start((0..5).map(fake).collect(), "R".into(), move |e| tx.lock().unwrap().send(e).unwrap());
        q.start((0..2).map(fake).collect(), "R".into(), |_| {});
        assert_eq!(q.pending(), 7);
        q.cancel_all();
        // The item already running (held at the gate) keeps its slot until it finishes.
        assert!(q.pending() <= 1, "{}", q.pending());
        drop(held);
        while !matches!(rx.recv_timeout(T).unwrap(), ExportEvent::Finished { cancelled: true, .. }) {}
        let until = std::time::Instant::now() + T;
        while q.pending() > 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(q.pending(), 0);
    }

    #[test]
    fn disk_full_cancels_the_rest_of_the_job() {
        let q = ExportQueue::with_hooks(1, |_| Some(1), |it: &ExportItem, _: &str| {
            if it.path.ends_with("\\1.jpg") {
                Err(MediaError::DiskFull)
            } else {
                ok_outcome(it)
            }
        });
        let (job, events) = run_job(&q, (0..10).map(fake).collect(), "R");
        let res = results(&events);
        assert_eq!(res.len(), 2, "{events:?}");
        assert_eq!(res[1], &Err(MediaError::DiskFull));
        assert_eq!(events.last(), Some(&ExportEvent::Finished { job, cancelled: true }));
    }

    #[test]
    fn panicking_item_fails_alone() {
        let q = ExportQueue::with_hooks(2, |_| Some(1), |it: &ExportItem, _: &str| {
            if it.path.ends_with("\\0.jpg") {
                panic!("decoder exploded");
            }
            ok_outcome(it)
        });
        let (_, events) = run_job(&q, (0..4).map(fake).collect(), "R");
        let res = results(&events);
        assert_eq!(res.len(), 4);
        assert_eq!(res.iter().filter(|r| matches!(r, Err(MediaError::Decode(m)) if m.contains("panicked"))).count(), 1);
    }

    #[test]
    fn item_threads_split_the_cores() {
        assert_eq!(item_threads(7, 7, 1, 0, false), 7, "a single item gets every thread");
        assert_eq!(item_threads(7, 7, 1, 9, false), 1, "a batch on 7 workers: one each");
        assert_eq!(item_threads(7, 7, 2, 0, false), 3);
        assert_eq!(item_threads(7, 7, 7, 0, false), 1);
        assert_eq!(item_threads(7, 7, 1, 20, true), 7, "an item running alone gets them all");
        assert_eq!(item_threads(1, 1, 1, 5, false), 1);
    }

    #[test]
    fn export_workers_share_render_threads() {
        // One item alone: all 8 threads. A batch on 4 workers: never more than 8 in total.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let total = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (s, t, p) = (seen.clone(), total.clone(), peak.clone());
        let q = ExportQueue::with_threads_hook(4, 8, move |it: &ExportItem, _: &str, threads: usize| {
            s.lock().unwrap().push(threads);
            p.fetch_max(t.fetch_add(threads, Ordering::SeqCst) + threads, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            t.fetch_sub(threads, Ordering::SeqCst);
            ok_outcome(it)
        });
        run_job(&q, vec![fake(0)], "R");
        assert_eq!(*seen.lock().unwrap(), vec![8]);
        seen.lock().unwrap().clear();
        run_job(&q, (0..12).map(fake).collect(), "R");
        let got = seen.lock().unwrap().clone();
        assert_eq!(got.len(), 12);
        assert_eq!(got[0], 2, "first of a 12-item batch on 4 workers: {got:?}");
        assert!(peak.load(Ordering::SeqCst) <= 8 + 8 / 2, "peak threads {}", peak.load(Ordering::SeqCst));
        assert!(got.iter().filter(|&&t| t == 2).count() >= 8, "{got:?}");
    }

    #[test]
    fn empty_job_finishes_once() {
        let q = ExportQueue::with_hooks(1, |_| Some(1), |it: &ExportItem, _: &str| ok_outcome(it));
        let (job, events) = run_job(&q, Vec::new(), "R");
        assert_eq!(events, vec![ExportEvent::Finished { job, cancelled: false }]);
    }

    /// Timing probe: cargo test --release --lib time_export_one -- --ignored --nocapture
    #[test]
    #[ignore]
    fn time_export_one() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("big.jpg");
        write_jpeg(&src, 6000, 4000);
        let it = ExportItem {
            recipe: Recipe { crop: crate::edit::recipe::Rect { x: 0.1, y: 0.1, w: 0.8, h: 0.8 }, brightness: 0.2, ..Recipe::default() },
            ..item(&src)
        };
        let t = std::time::Instant::now();
        let out = export_one(&it, "Redigeret").unwrap();
        println!("export_one 6000x4000 crop+brightness -> {} in {:?}", out.output, t.elapsed());
    }

    #[test]
    fn header_size_reads_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        write_png(&png, 30, 20);
        let jpg = dir.path().join("a.JPG");
        write_jpeg(&jpg, 17, 9);
        let avif = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sample.avif");
        assert_eq!(header_size(&png), Some((30, 20)));
        assert_eq!(header_size(&jpg), Some((17, 9)));
        let jfif = dir.path().join("b.jfif");
        write_jpeg(&jfif, 13, 7);
        assert_eq!(header_size(&jfif), Some((13, 7)));
        assert_eq!(header_size(&avif), Some((640, 480)));
        let jxl = dir.path().join("a.jxl");
        let img = image::RgbaImage::from_pixel(33, 21, image::Rgba([10, 20, 30, 255]));
        std::fs::write(&jxl, encode(&img, OutputFormat::Jxl, 90, &EncodeMeta::default()).unwrap()).unwrap();
        assert_eq!(header_size(&jxl), Some((33, 21)));
        assert_eq!(header_size(&dir.path().join("gone.png")), None);
    }

    #[test]
    fn weight_counts_source_and_output() {
        use crate::edit::recipe::{Aspect, Mode, Rect};
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        write_png(&png, 300, 200);
        assert_eq!(item_weight(&item(&png)), Some(2 * 60_000));
        let crop = ExportItem { recipe: Recipe { crop: Rect { x: 0.0, y: 0.0, w: 0.5, h: 0.5 }, ..Recipe::default() }, ..item(&png) };
        assert_eq!(item_weight(&crop), Some(60_000 + 15_000));
        // Fit with a margin on a tall canvas: the output is several times the source.
        let fit = ExportItem {
            recipe: Recipe { mode: Mode::Fit, aspect: Aspect::Ratio { w: 1, h: 4 }, margin: 0.25, ..Recipe::default() },
            ..item(&png)
        };
        let w = item_weight(&fit).unwrap();
        assert!(w > 4 * 60_000, "{w}");
        // Unusable header or recipe: unknown (whole budget).
        assert_eq!(item_weight(&item(&dir.path().join("gone.png"))), None);
        let bad = ExportItem { recipe: Recipe { brightness: 5.0, ..Recipe::default() }, ..item(&png) };
        assert_eq!(item_weight(&bad), None);
    }

    #[test]
    fn panicking_size_read_runs_alone_and_job_finishes() {
        let (peak, run) = tracking_run(30);
        let q = ExportQueue::with_hooks(
            4,
            |it: &ExportItem| if it.path.ends_with("\\2.jpg") { panic!("header parser exploded") } else { Some(1) },
            run,
        );
        let (job, events) = run_job(&q, (0..6).map(fake).collect(), "R");
        let res = results(&events);
        // The item whose size read panicked still runs (alone, on the whole budget) and so do the rest.
        assert_eq!(res.len(), 6, "{events:?}");
        assert!(res.iter().all(|r| r.is_ok()));
        assert_eq!(events.iter().filter(|e| matches!(e, ExportEvent::Finished { .. })).count(), 1);
        assert_eq!(events.last(), Some(&ExportEvent::Finished { job, cancelled: false }));
        assert!(peak.load(Ordering::SeqCst) >= 1);
        // All 4 workers survived: a second job with 4 concurrent small items still runs in parallel.
        let (peak, run) = tracking_run(100);
        let q2 = ExportQueue::with_hooks(4, |it: &ExportItem| if it.path.ends_with("\\0.jpg") { panic!("boom") } else { Some(1) }, run);
        run_job(&q2, (0..9).map(fake).collect(), "R");
        assert!(peak.load(Ordering::SeqCst) >= 2);
    }
}
