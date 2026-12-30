//! Hover scrubbing in the grid: a sprite sheet of frames spread over a video, made on request and
//! kept on disk next to the thumbnail cache. The grid shows one cell of it under the pointer, so
//! no video element and no sound is ever involved. Frames come from the same two functions as the
//! seek-bar preview (`video_info::frame_at` and `ffmpeg::frame_jpeg`), several at a time, and
//! one strip is made at a time: a newer request, or the pointer leaving, stops the one being made.
//! No Tauri dependency beyond the http types of `serve`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::RgbaImage;
use serde::Serialize;

use crate::decode::encode_jpeg;
use crate::frames::FrameJobs;
use crate::thumbs::ThumbCache;
use crate::transcode::{MfSession, TranscodeError};

/// Frames in a strip. A default tile is 170 px wide, so 16 frames give a new frame for every
/// 10 px the pointer moves (5 px on the smallest tile, 32 px on the largest), which is as fine as
/// a hand steers; each frame costs a seek and a key-frame decode, so more frames make the first
/// hover slower and the file larger in proportion, for steps nobody can aim at.
pub const FRAMES: u32 = 16;
/// Cells per row of the sheet: 4 x 4, close to square, which the webview decodes in one piece.
pub const COLUMNS: u32 = 4;
/// Longer side of a frame: a default tile at up to 188 % display scaling, a 320 px tile at 100 %.
pub const FRAME_EDGE: u32 = 320;
/// Shorter videos keep their poster: there is nothing to scrub through.
pub const MIN_SECONDS: f64 = 2.0;
/// Bump when strips are made differently, so old cache files are not reused. The strip's URL
/// carries it too (`hoverStripUrl` in src/lib/mediaUrl.ts).
pub const STRIP_VERSION: u32 = 1;
/// Strips kept on disk (about 0.1-0.3 MB each), enforced once per start like the thumbnails.
pub const CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;
const JPEG_QUALITY: u8 = 78;
const BG: [u8; 3] = [0x0e, 0x0e, 0x0f];
/// Frames decoded at the same time (each on a thread and reader, or FFmpeg process, of its own).
const MAX_WORKERS: usize = 4;
/// The one slot every strip runs in: one strip at a time, whatever the video.
const SLOT: &str = "hover-strip";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Size of a strip's frames for a picture of `w` x `h`: the longer side at most `FRAME_EDGE`
/// (never enlarged), both sides even.
pub(crate) fn frame_size(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (w.max(2) as f64, h.max(2) as f64);
    let scale = (FRAME_EDGE as f64 / w.max(h)).min(1.0);
    let side = |v: f64| (((v * scale).round() as u32) & !1).max(2);
    (side(w), side(h))
}

/// Rows of the sheet.
pub(crate) const fn rows() -> u32 {
    FRAMES.div_ceil(COLUMNS)
}

/// Top-left corner of cell `i` in a sheet of `fw` x `fh` frames.
pub(crate) fn cell_origin(i: u32, fw: u32, fh: u32) -> (u32, u32) {
    ((i % COLUMNS) * fw, (i / COLUMNS) * fh)
}

/// Where the frames are taken: the middle of each of `FRAMES` equal stretches of the video, so the
/// frame shown for a pointer position is at most half a stretch away from it.
pub(crate) fn frame_times(duration: f64) -> Vec<f64> {
    crate::video_strip::tile_times(duration, FRAMES)
}

fn resized(frame: &RgbaImage, w: u32, h: u32) -> Result<RgbaImage, String> {
    if frame.dimensions() == (w, h) {
        return Ok(frame.clone());
    }
    let src = fast_image_resize::images::ImageRef::new(frame.width(), frame.height(), frame.as_raw(), PixelType::U8x4).map_err(|e| format!("resize: {e}"))?;
    let mut dst = Image::new(w, h, PixelType::U8x4);
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new().resize(&src, &mut dst, &opts).map_err(|e| format!("resize: {e}"))?;
    RgbaImage::from_raw(w, h, dst.into_vec()).ok_or_else(|| "resize: bad frame size".to_string())
}

/// The sheet of `frames` (in time order): every frame scaled to the first one's shape, a frame
/// that could not be read showing the one before it (the first ones, the one after). None when
/// there is no frame at all.
pub(crate) fn compose(frames: &[Option<RgbaImage>]) -> Result<Option<RgbaImage>, String> {
    let Some(first) = frames.iter().flatten().next() else { return Ok(None) };
    let (fw, fh) = frame_size(first.width(), first.height());
    let mut sheet = RgbaImage::from_pixel(COLUMNS * fw, rows() * fh, image::Rgba([BG[0], BG[1], BG[2], 255]));
    let mut last = resized(first, fw, fh)?;
    for (i, frame) in frames.iter().enumerate() {
        if let Some(f) = frame {
            last = resized(f, fw, fh)?;
        }
        let (x, y) = cell_origin(i as u32, fw, fh);
        image::imageops::replace(&mut sheet, &last, x as i64, y as i64);
    }
    Ok(Some(sheet))
}

/// Why there is no strip.
#[derive(Debug, Clone, PartialEq)]
pub enum NoStrip {
    /// A newer request came in, or the pointer left.
    Cancelled,
    /// Under `MIN_SECONDS`.
    TooShort,
    /// Not a video Lumen can read frames of (said in the log by the caller).
    Failed(String),
}

/// One frame for the strip, or why not.
type Grab<'a> = &'a (dyn Fn(f64, &dyn Fn() -> bool) -> Result<RgbaImage, TranscodeError> + Sync);

/// Takes the frames at `times` with `grab`, up to `workers` at once, and packs them into the
/// sheet. `cancelled` is asked on this thread while the workers run (every 10 ms, and whenever a
/// worker ends); the workers see its answer before every frame, and FFmpeg within a few ms.
pub(crate) fn sheet_of(times: &[f64], workers: usize, grab: Grab, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, NoStrip> {
    let frames: Vec<Mutex<Option<RgbaImage>>> = times.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(cancelled());
    let first_error: Mutex<Option<String>> = Mutex::new(None);
    let workers = workers.clamp(1, times.len().max(1));
    let running = AtomicUsize::new(workers);
    let waiter = std::thread::current();
    let stop = || stopped.load(Ordering::Relaxed);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                // One Media Foundation session per worker: the frames' own start and stop then
                // only count up and down.
                let _mf = MfSession::start().map_err(|e| eprintln!("lumen: hover strip: Media Foundation did not start: {e}")).ok();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= times.len() || stop() {
                        break;
                    }
                    match grab(times[i], &stop) {
                        Ok(frame) => *lock(&frames[i]) = Some(frame),
                        Err(TranscodeError::Cancelled) => stopped.store(true, Ordering::Relaxed),
                        Err(TranscodeError::Failed(e)) => {
                            lock(&first_error).get_or_insert_with(|| format!("frame at {:.2} s: {e}", times[i]));
                        }
                    }
                }
                running.fetch_sub(1, Ordering::SeqCst);
                waiter.unpark();
            });
        }
        while running.load(Ordering::SeqCst) > 0 {
            if cancelled() {
                stopped.store(true, Ordering::Relaxed);
            }
            std::thread::park_timeout(std::time::Duration::from_millis(10));
        }
    });
    if stop() || cancelled() {
        return Err(NoStrip::Cancelled);
    }
    let frames: Vec<Option<RgbaImage>> = frames.into_iter().map(|f| f.into_inner().unwrap_or_else(|e| e.into_inner())).collect();
    let error = first_error.into_inner().unwrap_or_else(|e| e.into_inner());
    match compose(&frames).map_err(NoStrip::Failed)? {
        Some(sheet) => Ok(sheet),
        None => Err(NoStrip::Failed(error.unwrap_or_else(|| "no frame could be read".into()))),
    }
}

/// What a strip needs to know of a video before reading its frames.
struct Facts {
    /// Seconds.
    duration: f64,
    /// Whether FFmpeg reads the frames before Windows does.
    ffmpeg_first: bool,
}

/// Whether FFmpeg should read a video's frames before Media Foundation, from Windows' name for
/// the codec (`video_info::video_info`). HEVC is the one case measured where Windows is the worse
/// choice: its decoder takes about 1 GB per reader on 4K and two to four times as long per frame
/// as FFmpeg on files with frequent key frames, while H.264 and VP8 are twice as fast through
/// Windows as through an FFmpeg process per frame.
pub(crate) fn ffmpeg_first(windows_codec: Option<&str>) -> bool {
    windows_codec.is_some_and(|c| c.starts_with("HEVC"))
}

/// How long the video is and who reads it, as far as Windows or FFmpeg can say.
fn facts_of(path: &Path) -> Result<Facts, String> {
    let windows = match crate::video_info::video_info(path) {
        Ok(info) => match info.duration {
            Some(duration) => return Ok(Facts { duration, ffmpeg_first: ffmpeg_first(info.video_codec.as_deref()) }),
            None => "Windows gives no length".to_string(),
        },
        Err(e) => e.to_string(),
    };
    if crate::ffmpeg::tools().is_none() {
        return Err(windows);
    }
    match crate::ffmpeg::probe(path) {
        Ok(p) if p.video.is_none() => Err("the file has no video".into()),
        // Windows could not even describe the file: its frames are FFmpeg's.
        Ok(p) => match p.duration.filter(|d| *d > 0.0) {
            Some(duration) => Ok(Facts { duration, ffmpeg_first: true }),
            None => Err(format!("{windows}; FFmpeg gives no length")),
        },
        Err(e) => Err(format!("{windows}; FFmpeg: {e}")),
    }
}

/// Reads frames with the two functions the seek-bar preview uses (`protocol::decode_frame`):
/// Media Foundation (in-process) and FFmpeg (one process per frame), the better one for the video
/// first and the other for what the first can't decode. A reader that has failed on the video is
/// not tried again for the frames that follow.
struct Frames<'a> {
    path: &'a Path,
    ffmpeg_first: bool,
    mf_failed: AtomicBool,
    ffmpeg_failed: AtomicBool,
}

impl<'a> Frames<'a> {
    fn new(path: &'a Path, ffmpeg_first: bool) -> Self {
        Frames { path, ffmpeg_first, mf_failed: AtomicBool::new(false), ffmpeg_failed: AtomicBool::new(false) }
    }

    /// About twice `FRAME_EDGE` wide: Windows' scaler is coarse, and `compose` halves it cleanly.
    fn windows_frame(&self, seconds: f64) -> Result<RgbaImage, TranscodeError> {
        crate::video_info::frame_at(self.path, seconds, FRAME_EDGE * 2).map_err(TranscodeError::Failed)
    }

    /// `FRAME_EDGE` wide: FFmpeg filters as it scales.
    fn ffmpeg_frame(&self, seconds: f64, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, TranscodeError> {
        let jpeg = crate::ffmpeg::key_frame_jpeg(self.path, seconds, FRAME_EDGE, cancelled)?;
        image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
            .map(|img| img.to_rgba8())
            .map_err(|e| TranscodeError::Failed(crate::error::MediaError::Decode(format!("ffmpeg frame: {e}"))))
    }

    /// The frame at `seconds`. This is the one place a strip's frames pass through.
    fn grab(&self, seconds: f64, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, TranscodeError> {
        let ffmpeg = crate::ffmpeg::tools().is_some();
        let mut first_error = None;
        for use_ffmpeg in [self.ffmpeg_first, !self.ffmpeg_first] {
            let failed = if use_ffmpeg { &self.ffmpeg_failed } else { &self.mf_failed };
            if failed.load(Ordering::Relaxed) || (use_ffmpeg && !ffmpeg) {
                continue;
            }
            match if use_ffmpeg { self.ffmpeg_frame(seconds, cancelled) } else { self.windows_frame(seconds) } {
                Ok(frame) => return Ok(frame),
                Err(TranscodeError::Cancelled) => return Err(TranscodeError::Cancelled),
                Err(TranscodeError::Failed(e)) => {
                    failed.store(true, Ordering::Relaxed);
                    first_error.get_or_insert(e);
                }
            }
        }
        Err(TranscodeError::Failed(first_error.unwrap_or_else(|| crate::error::MediaError::Unsupported("nothing on this PC can read this video's frames".into()))))
    }
}

fn workers() -> usize {
    (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2).clamp(1, MAX_WORKERS)
}

/// The strip of the video at `path` as a JPEG.
pub fn render(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, NoStrip> {
    Ok(encode_jpeg(&sheet(path, cancelled)?.0, JPEG_QUALITY, BG))
}

/// The sheet of `FRAMES` frames, and how long the video is.
pub(crate) fn sheet(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<(RgbaImage, f64), NoStrip> {
    let Facts { duration, ffmpeg_first } = facts_of(path).map_err(NoStrip::Failed)?;
    if duration < MIN_SECONDS {
        return Err(NoStrip::TooShort);
    }
    if cancelled() {
        return Err(NoStrip::Cancelled);
    }
    let source = Frames::new(path, ffmpeg_first);
    // HEVC without FFmpeg is Windows' to read: two readers, for the memory each takes on 4K.
    let at_once = if ffmpeg_first && crate::ffmpeg::tools().is_none() { workers().min(2) } else { workers() };
    let sheet = sheet_of(&frame_times(duration), at_once, &|t, stop| source.grab(t, stop), cancelled)?;
    Ok((sheet, duration))
}

/// What the grid is told about a strip.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum StripReply {
    /// The strip is in the cache: `frames` cells, `columns` per row, for the file version
    /// `modified_ms` / `size` (they name it in the strip's URL).
    #[serde(rename_all = "camelCase")]
    Ready { frames: u32, columns: u32, modified_ms: i64, size: u64 },
    /// This video gets none (too short, or its frames can't be read): it keeps its poster.
    None,
    /// Overtaken by a newer request, or cancelled: ask again when the pointer comes back.
    Cancelled,
}

/// Cache key of the strip of a file version.
pub fn strip_key(path: &Path, size: u64, modified_ms: i64) -> String {
    format!("{}s{STRIP_VERSION}", crate::thumbs::cache_key(path, size, modified_ms))
}

/// Makes a strip's JPEG ([`render`]; tests put their own in its place).
type Render<'a> = dyn Fn(&Path, &dyn Fn() -> bool) -> Result<Vec<u8>, NoStrip> + 'a;

/// The strips on disk and the one being made.
pub struct HoverStrips {
    cache: ThumbCache,
    jobs: FrameJobs,
    /// Requests up to this number were cancelled by the grid (the pointer left their tile).
    cancelled_to: AtomicU64,
    /// Keys of file versions that give no strip (too short, unreadable): not tried again this run.
    none: Mutex<HashSet<String>>,
}

impl HoverStrips {
    /// Strips are kept in `dir` (memory only when it can't be made, like the thumbnails).
    pub fn new(dir: PathBuf) -> HoverStrips {
        HoverStrips { cache: ThumbCache::new(dir), jobs: FrameJobs::new(), cancelled_to: AtomicU64::new(0), none: Mutex::new(HashSet::new()) }
    }

    /// Removes the least recently shown strips beyond `CACHE_MAX_BYTES`.
    pub fn prune(&self) {
        self.cache.prune(CACHE_MAX_BYTES);
    }

    /// The cached strip of a file version (what the `hover` route serves).
    pub fn get(&self, path: &Path, size: u64, modified_ms: i64) -> Option<Vec<u8>> {
        self.cache.get_key(&strip_key(path, size, modified_ms))
    }

    /// The grid no longer wants request `request` (or any before it).
    pub fn cancel(&self, request: u64) {
        self.cancelled_to.fetch_max(request, Ordering::SeqCst);
    }

    /// The strip of `path` for the grid's request number `request` (they only grow): from the
    /// cache, else made now with `render`. Waits for a strip that is being made to stop first;
    /// the newest request wins.
    pub fn strip(&self, path: &Path, request: u64) -> StripReply {
        self.strip_with(path, request, &render)
    }

    fn strip_with(&self, path: &Path, request: u64, render: &Render) -> StripReply {
        let md = match std::fs::metadata(path) {
            Ok(md) if md.is_file() => md,
            Ok(_) => return StripReply::None,
            Err(e) => {
                eprintln!("lumen: hover strip of {}: {e}", path.display());
                return StripReply::None;
            }
        };
        let (size, modified_ms) = (md.len(), crate::scan::modified_ms(&md));
        let key = strip_key(path, size, modified_ms);
        let ready = StripReply::Ready { frames: FRAMES, columns: COLUMNS, modified_ms, size };
        // Reading it also marks it as shown (the cache drops the least recently shown first) and
        // notices a strip the user cleared in Settings.
        if self.cache.get_key(&key).is_some() {
            return ready;
        }
        if lock(&self.none).contains(&key) {
            return StripReply::None;
        }
        // Not remembered: it may be downloaded later.
        if crate::cloud::online_only(&md) {
            return StripReply::None;
        }
        let cancelled = || self.cancelled_to.load(Ordering::SeqCst) >= request;
        let made = self.jobs.run(Path::new(SLOT), |overtaken| {
            if cancelled() {
                return Err(NoStrip::Cancelled);
            }
            let started = std::time::Instant::now();
            let bytes = render(path, &|| overtaken() || cancelled())?;
            eprintln!("lumen: hover strip of {} made in {} ms ({} KB)", path.display(), started.elapsed().as_millis(), bytes.len() / 1024);
            Ok(bytes)
        });
        match made {
            // A newer request took the slot while this one waited.
            None | Some(Err(NoStrip::Cancelled)) => StripReply::Cancelled,
            Some(Ok(bytes)) => {
                if let Err(e) = self.cache.put(&key, bytes) {
                    eprintln!("lumen: hover strip of {} could not be stored: {e}", path.display());
                    return StripReply::None;
                }
                ready
            }
            Some(Err(NoStrip::TooShort)) => {
                lock(&self.none).insert(key);
                StripReply::None
            }
            Some(Err(NoStrip::Failed(e))) => {
                eprintln!("lumen: no hover strip for {}: {e}", path.display());
                lock(&self.none).insert(key);
                StripReply::None
            }
        }
    }
}

/// The file version a strip URL names: `v=<modified_ms>-<size>-s<STRIP_VERSION>`.
fn url_version(query: Option<&str>) -> Option<(i64, u64)> {
    let v = query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == "v")?.1;
    let mut parts = v.rsplitn(3, '-');
    let version = parts.next()?.strip_prefix('s')?.parse::<u32>().ok()?;
    let size = parts.next()?.parse::<u64>().ok()?;
    let modified = parts.next()?.parse::<i64>().ok()?;
    (version == STRIP_VERSION).then_some((modified, size))
}

/// The `hover` route of the media protocol: the cached strip of the file version the URL names.
/// Its bytes never change, so the webview may keep them; a miss is never kept.
pub fn serve(strips: &HoverStrips, path: &Path, query: Option<&str>) -> tauri::http::Response<Vec<u8>> {
    let hit = url_version(query).and_then(|(modified, size)| strips.get(path, size, modified));
    match hit {
        Some(bytes) => crate::protocol::builder(200)
            .header("Content-Type", "image/jpeg")
            .header("Cache-Control", "max-age=31536000, immutable")
            .body(bytes)
            .expect("static response is valid"),
        None => crate::protocol::builder(404).header("Cache-Control", "no-store").body(Vec::new()).expect("static response is valid"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn solid(w: u32, h: u32, c: [u8; 3]) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba([c[0], c[1], c[2], 255]))
    }

    #[test]
    fn frames_keep_the_videos_shape_within_the_edge() {
        assert_eq!(frame_size(1920, 1080), (320, 180));
        assert_eq!(frame_size(640, 360), (320, 180));
        assert_eq!(frame_size(1080, 1920), (180, 320));
        assert_eq!(frame_size(3840, 1608), (320, 134));
        // Small videos are not enlarged; odd sides become even.
        assert_eq!(frame_size(160, 121), (160, 120));
        assert_eq!(frame_size(1, 1), (2, 2));
    }

    #[test]
    fn the_sheet_is_four_by_four_in_reading_order() {
        assert_eq!(rows(), 4);
        assert_eq!(cell_origin(0, 320, 180), (0, 0));
        assert_eq!(cell_origin(3, 320, 180), (960, 0));
        assert_eq!(cell_origin(4, 320, 180), (0, 180));
        assert_eq!(cell_origin(15, 320, 180), (960, 540));
    }

    #[test]
    fn frames_sit_in_the_middle_of_sixteen_stretches() {
        let t = frame_times(64.0);
        assert_eq!(t.len(), 16);
        assert_eq!((t[0], t[1], t[15]), (2.0, 6.0, 62.0));
    }

    #[test]
    fn a_missing_frame_shows_the_one_before_it() {
        let mut frames: Vec<Option<RgbaImage>> = (0..16).map(|i| Some(solid(640, 360, [i * 10, 0, 0]))).collect();
        frames[0] = None;
        frames[5] = None;
        let sheet = compose(&frames).unwrap().unwrap();
        assert_eq!(sheet.dimensions(), (1280, 720));
        let red = |i: u32| {
            let (x, y) = cell_origin(i, 320, 180);
            sheet.get_pixel(x + 160, y + 90)[0]
        };
        // The first frame is missing: the next one stands in.
        assert_eq!((red(0), red(1), red(4), red(5), red(6), red(15)), (10, 10, 40, 40, 60, 150));
        assert_eq!(compose(&vec![None; 16]).unwrap(), None);
    }

    #[test]
    fn frames_are_taken_in_parallel_and_packed_in_time_order() {
        let times = frame_times(32.0);
        let grab = |t: f64, _: &dyn Fn() -> bool| Ok(solid(64, 36, [t as u8, 0, 0]));
        let sheet = sheet_of(&times, 4, &grab, &|| false).unwrap();
        assert_eq!(sheet.dimensions(), (256, 144));
        for (i, t) in times.iter().enumerate() {
            let (x, y) = cell_origin(i as u32, 64, 36);
            assert_eq!(sheet.get_pixel(x + 5, y + 5)[0], *t as u8, "cell {i}");
        }
    }

    #[test]
    fn a_strip_stops_when_it_is_no_longer_wanted() {
        let taken = AtomicUsize::new(0);
        let grab = |_: f64, stop: &dyn Fn() -> bool| {
            // The third frame is still being read when the strip is cancelled.
            if taken.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
                while !stop() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Ok(solid(64, 36, [0, 0, 0]))
        };
        // Cancelled during the third frame: the rest are never read.
        let r = sheet_of(&frame_times(32.0), 1, &grab, &|| taken.load(Ordering::SeqCst) >= 3);
        assert_eq!(r, Err(NoStrip::Cancelled));
        assert_eq!(taken.load(Ordering::SeqCst), 3);
        // FFmpeg reporting it was stopped ends the strip too.
        let stopped = |_: f64, _: &dyn Fn() -> bool| Err(TranscodeError::Cancelled);
        assert_eq!(sheet_of(&frame_times(32.0), 2, &stopped, &|| false), Err(NoStrip::Cancelled));
    }

    #[test]
    fn a_video_without_readable_frames_fails_with_the_first_reason() {
        let grab = |t: f64, _: &dyn Fn() -> bool| Err(TranscodeError::Failed(crate::error::MediaError::Decode(format!("bad {t}"))));
        match sheet_of(&[1.0, 3.0], 1, &grab, &|| false) {
            Err(NoStrip::Failed(e)) => assert!(e.contains("frame at 1.00 s") && e.contains("bad 1"), "{e}"),
            other => panic!("{other:?}"),
        }
    }

    fn video_file(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, b"not really a video").unwrap();
        p
    }

    #[test]
    fn a_strip_is_made_once_and_then_served_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let strips = HoverStrips::new(dir.path().join("hover"));
        let video = video_file(dir.path(), "a.mp4");
        let made = AtomicUsize::new(0);
        let render = |_: &Path, _: &dyn Fn() -> bool| {
            made.fetch_add(1, Ordering::SeqCst);
            Ok(vec![0xFF, 0xD8, 1, 2, 3])
        };
        let reply = strips.strip_with(&video, 1, &render);
        let StripReply::Ready { frames: 16, columns: 4, modified_ms, size } = reply else { panic!("{reply:?}") };
        assert_eq!(size, 18);
        assert_eq!(strips.strip_with(&video, 2, &render), reply);
        assert_eq!(made.load(Ordering::SeqCst), 1);
        assert_eq!(strips.get(&video, size, modified_ms), Some(vec![0xFF, 0xD8, 1, 2, 3]));
        // Another version of the file has no strip yet.
        assert_eq!(strips.get(&video, size + 1, modified_ms), None);
        // On disk next to the thumbnails, under the version's key.
        assert!(dir.path().join("hover").join(format!("{}.sealed", strip_key(&video, size, modified_ms))).is_file());
        // A strip cleared in Settings is made again.
        std::fs::remove_file(dir.path().join("hover").join(format!("{}.sealed", strip_key(&video, size, modified_ms)))).unwrap();
        assert_eq!(strips.strip_with(&video, 3, &render), reply);
        assert_eq!(made.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn short_and_unreadable_videos_are_not_tried_twice() {
        let dir = tempfile::tempdir().unwrap();
        let strips = HoverStrips::new(dir.path().join("hover"));
        let tried = AtomicUsize::new(0);
        for (name, why) in [("short.mp4", NoStrip::TooShort), ("broken.mp4", NoStrip::Failed("no decoder".into()))] {
            let video = video_file(dir.path(), name);
            let render = |_: &Path, _: &dyn Fn() -> bool| {
                tried.fetch_add(1, Ordering::SeqCst);
                Err(why.clone())
            };
            assert_eq!(strips.strip_with(&video, 1, &render), StripReply::None);
            assert_eq!(strips.strip_with(&video, 2, &render), StripReply::None);
        }
        assert_eq!(tried.load(Ordering::SeqCst), 2);
        // A file that is gone, or a folder, gets none either.
        let never = |_: &Path, _: &dyn Fn() -> bool| panic!("not rendered");
        assert_eq!(strips.strip_with(&dir.path().join("missing.mp4"), 3, &never), StripReply::None);
        assert_eq!(strips.strip_with(dir.path(), 4, &never), StripReply::None);
    }

    #[test]
    fn leaving_the_tile_cancels_the_strip_and_it_can_be_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let strips = HoverStrips::new(dir.path().join("hover"));
        let video = video_file(dir.path(), "a.mp4");
        let started = AtomicBool::new(false);
        let slow = |_: &Path, stop: &dyn Fn() -> bool| {
            started.store(true, Ordering::SeqCst);
            while !stop() {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(NoStrip::Cancelled)
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(|| strips.strip_with(&video, 7, &slow));
            while !started.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            strips.cancel(7);
            assert_eq!(first.join().unwrap(), StripReply::Cancelled);
        });
        // A cancel that arrives before its request still stops it; older numbers stay cancelled.
        strips.cancel(9);
        let never = |_: &Path, _: &dyn Fn() -> bool| panic!("not rendered");
        assert_eq!(strips.strip_with(&video, 8, &never), StripReply::Cancelled);
        assert_eq!(strips.strip_with(&video, 9, &never), StripReply::Cancelled);
        // Nothing was remembered against the video: the next hover makes the strip.
        let quick = |_: &Path, _: &dyn Fn() -> bool| Ok(vec![0xFF, 0xD8]);
        assert!(matches!(strips.strip_with(&video, 10, &quick), StripReply::Ready { .. }));
    }

    #[test]
    fn a_newer_request_stops_the_strip_being_made() {
        let dir = tempfile::tempdir().unwrap();
        let strips = HoverStrips::new(dir.path().join("hover"));
        let (a, b) = (video_file(dir.path(), "a.mp4"), video_file(dir.path(), "b.mp4"));
        let started = AtomicBool::new(false);
        let slow = |_: &Path, stop: &dyn Fn() -> bool| {
            started.store(true, Ordering::SeqCst);
            while !stop() {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(NoStrip::Cancelled)
        };
        let quick = |_: &Path, _: &dyn Fn() -> bool| Ok(vec![0xFF, 0xD8]);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| strips.strip_with(&a, 1, &slow));
            while !started.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(matches!(strips.strip_with(&b, 2, &quick), StripReply::Ready { .. }));
            assert_eq!(first.join().unwrap(), StripReply::Cancelled);
        });
    }

    #[test]
    fn the_route_serves_only_the_named_version() {
        let dir = tempfile::tempdir().unwrap();
        let strips = HoverStrips::new(dir.path().join("hover"));
        let video = video_file(dir.path(), "a.mp4");
        let quick = |_: &Path, _: &dyn Fn() -> bool| Ok(vec![0xFF, 0xD8, 9]);
        let StripReply::Ready { modified_ms, size, .. } = strips.strip_with(&video, 1, &quick) else { panic!() };
        let hit = serve(&strips, &video, Some(&format!("v={modified_ms}-{size}-s{STRIP_VERSION}")));
        assert_eq!(hit.status(), 200);
        assert_eq!(hit.headers()["Content-Type"], "image/jpeg");
        assert!(hit.headers()["Cache-Control"].to_str().unwrap().contains("immutable"));
        assert_eq!(hit.body(), &vec![0xFF, 0xD8, 9]);
        for query in [None, Some("v=1-2-s1".to_string()), Some(format!("v={modified_ms}-{size}-s{}", STRIP_VERSION + 1)), Some(format!("v={modified_ms}-{size}"))] {
            let miss = serve(&strips, &video, query.as_deref());
            assert_eq!(miss.status(), 404, "{query:?}");
            assert_eq!(miss.headers()["Cache-Control"], "no-store");
        }
    }

    #[test]
    fn replies_serialize_for_the_grid() {
        let v = serde_json::to_value(StripReply::Ready { frames: 16, columns: 4, modified_ms: 5, size: 6 }).unwrap();
        assert_eq!(v, serde_json::json!({ "state": "ready", "frames": 16, "columns": 4, "modifiedMs": 5, "size": 6 }));
        assert_eq!(serde_json::to_value(StripReply::None).unwrap(), serde_json::json!({ "state": "none" }));
        assert_eq!(serde_json::to_value(StripReply::Cancelled).unwrap(), serde_json::json!({ "state": "cancelled" }));
    }

    fn ffmpeg_clip(dir: &Path, name: &str, args: &[&str]) -> Option<PathBuf> {
        let Some(tools) = crate::ffmpeg::tools() else {
            eprintln!("skipped: ffmpeg not found");
            return None;
        };
        let out = dir.join(name);
        let done = std::process::Command::new(&tools.ffmpeg).args(["-nostdin", "-v", "error", "-y"]).args(args).arg(&out).output().unwrap();
        assert!(done.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        Some(out)
    }

    /// Brightness of the middle of cell `i`.
    fn cell_luma(sheet: &image::RgbImage, i: u32) -> u32 {
        let (fw, fh) = (sheet.width() / COLUMNS, sheet.height() / rows());
        let (x, y) = cell_origin(i, fw, fh);
        let p = sheet.get_pixel(x + fw / 2, y + fh / 2);
        (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3
    }

    /// 8 s without sound that fade from black to white, a key frame every half second.
    fn fade_clip(dir: &Path) -> Option<PathBuf> {
        let source = "color=c=white:s=640x360:r=30:d=8,fade=t=in:d=8";
        ffmpeg_clip(dir, "fade.mp4", &["-f", "lavfi", "-i", source, "-an", "-g", "15", "-pix_fmt", "yuv420p", "-c:v", "libx264", "-preset", "ultrafast"])
    }

    #[test]
    fn a_real_video_gives_a_sheet_of_its_frames_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let Some(clip) = fade_clip(dir.path()) else { return };
        let jpeg = render(&clip, &|| false).unwrap();
        let sheet = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap().to_rgb8();
        assert_eq!(sheet.dimensions(), (4 * 320, 4 * 180));
        let lumas: Vec<u32> = (0..FRAMES).map(|i| cell_luma(&sheet, i)).collect();
        // Each cell is the video half a stretch into its sixteenth: brighter from cell to cell.
        assert!(lumas.windows(2).all(|w| w[1] > w[0]), "{lumas:?}");
        assert!(lumas[0] < 40 && lumas[15] > 215, "{lumas:?}");
    }

    #[test]
    fn hevc_goes_to_ffmpeg_first_and_the_rest_to_windows() {
        assert!(ffmpeg_first(Some("HEVC (H.265)")));
        for codec in ["H.264", "VP8", "VP9", "AV1", "Motion JPEG"] {
            assert!(!ffmpeg_first(Some(codec)), "{codec}");
        }
        assert!(!ffmpeg_first(None));
    }

    #[test]
    fn ffmpeg_takes_the_frames_windows_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let Some(clip) = fade_clip(dir.path()) else { return };
        // As when Media Foundation has failed on the video: every frame comes from FFmpeg.
        let source = Frames::new(&clip, true);
        source.mf_failed.store(true, Ordering::Relaxed);
        let sheet = sheet_of(&frame_times(8.0), 4, &|t, stop| source.grab(t, stop), &|| false).unwrap();
        assert_eq!(sheet.dimensions(), (4 * 320, 4 * 180));
        let sheet = image::DynamicImage::ImageRgba8(sheet).to_rgb8();
        let lumas: Vec<u32> = (0..FRAMES).map(|i| cell_luma(&sheet, i)).collect();
        assert!(lumas.windows(2).all(|w| w[1] > w[0]), "{lumas:?}");
        // Stopped at once when it is no longer wanted.
        assert_eq!(sheet_of(&frame_times(8.0), 4, &|t, stop| source.grab(t, stop), &|| true), Err(NoStrip::Cancelled));
        assert!(!source.ffmpeg_failed.load(Ordering::Relaxed), "being stopped is not a failure of the reader");
    }

    #[test]
    fn windows_takes_the_frames_ffmpeg_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let Some(clip) = fade_clip(dir.path()) else { return };
        // A video FFmpeg is asked first for (HEVC), where FFmpeg has failed.
        let source = Frames::new(&clip, true);
        source.ffmpeg_failed.store(true, Ordering::Relaxed);
        let frame = source.grab(4.0, &|| false).unwrap();
        // From Windows: about twice the strip's frame, for `compose` to halve.
        assert_eq!(frame.dimensions(), (640, 360));
        assert!(!source.mf_failed.load(Ordering::Relaxed));
        // With both readers failed there is nothing left to ask.
        source.mf_failed.store(true, Ordering::Relaxed);
        assert!(matches!(source.grab(4.0, &|| false), Err(TranscodeError::Failed(_))));
    }

    #[test]
    fn short_videos_and_files_that_are_no_video_give_no_strip() {
        let dir = tempfile::tempdir().unwrap();
        let Some(short) = ffmpeg_clip(dir.path(), "short.mp4", &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=1.2", "-an", "-pix_fmt", "yuv420p", "-c:v", "libx264", "-preset", "ultrafast"]) else {
            return;
        };
        assert_eq!(render(&short, &|| false), Err(NoStrip::TooShort));
        let junk = video_file(dir.path(), "junk.mp4");
        assert!(matches!(render(&junk, &|| false), Err(NoStrip::Failed(_))));
    }

    /// `LUMEN_FILE=<video> cargo test --release --lib hover_strip_real -- --ignored --nocapture`
    /// (`LUMEN_STRIP_OUT=<file.jpg>` keeps the sheet; `LUMEN_READER=ffmpeg` or `windows` takes
    /// every frame with that reader instead of the one `render` picks; `LUMEN_WORKERS=<n>` sets
    /// how many frames are read at once.)
    #[test]
    #[ignore = "needs a real file"]
    fn hover_strip_real() {
        let p = PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        let n = std::env::var("LUMEN_WORKERS").ok().and_then(|v| v.parse().ok()).unwrap_or_else(workers);
        let forced = std::env::var("LUMEN_READER").ok();
        for round in 0..3 {
            // Timed as `render` runs: finding the length and codec, the frames, the JPEG.
            let t = std::time::Instant::now();
            let facts = facts_of(&p).unwrap();
            let source = Frames::new(&p, facts.ffmpeg_first);
            match forced.as_deref() {
                Some("ffmpeg") => source.mf_failed.store(true, Ordering::Relaxed),
                Some("windows") => source.ffmpeg_failed.store(true, Ordering::Relaxed),
                Some(other) => panic!("LUMEN_READER is ffmpeg or windows, not {other}"),
                None => {}
            }
            let sheet = sheet_of(&frame_times(facts.duration), n, &|t, stop| source.grab(t, stop), &|| false).unwrap();
            let jpeg = encode_jpeg(&sheet, JPEG_QUALITY, BG);
            let reader = forced.as_deref().unwrap_or(if facts.ffmpeg_first { "ffmpeg first" } else { "windows first" });
            println!("round {round}: strip of {} KB in {:?} ({n} at once, {reader})", jpeg.len() / 1024, t.elapsed());
            if let Ok(out) = std::env::var("LUMEN_STRIP_OUT") {
                std::fs::write(out, &jpeg).unwrap();
            }
        }
    }
}
