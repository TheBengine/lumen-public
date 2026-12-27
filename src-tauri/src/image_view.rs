//! The viewer's picture route, `media://…/view/<path>?edge=<px>[&full=1]`.
//!
//! Rust decides how a photo reaches the screen, from its content (not its name):
//! - formats the webview decodes itself (JPEG, PNG, WebP, GIF, BMP, AVIF) are sent as they are
//!   when they are not much larger than the screen, when they are animated, or for `full=1`;
//! - everything else gets a display preview: decoded in Rust (libjpeg-turbo DCT scaling, WIC
//!   scaling for HEIF), Lanczos3 to the screen's long edge, sent as JPEG (PNG when it has
//!   transparency, so the checkerboard shows through);
//! - `quick=1` is a small preview for flipping through photos: cheap enough to have many
//!   neighbours ready and to show each photo while a key is held (its own slots and cache);
//! - `full=1` for formats the webview cannot decode is the whole image (kept in a byte-budget LRU).
//!
//! Decodes are coalesced (identical requests share one decode) and run in a few slots, newest
//! request first; when the user flips past many files, old waiting requests are dropped (503)
//! so the photo they stop on never waits behind the ones they skipped.
//!
//! No Tauri dependency beyond the http types.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use image::RgbaImage;
use lru::LruCache;
use tauri::http;

use crate::decode::{decode_page_for_display, decode_page_full, decode_page_quick, encode_jpeg};
use crate::error::MediaError;
use crate::scan::modified_ms;

/// Fit previews kept (a 2560 px JPEG is about 0.5–1.5 MB).
const FIT_BUDGET: usize = 160 * 1024 * 1024;
/// Full-resolution pictures of formats the webview cannot decode (HEIC, JXL, ...).
const FULL_BUDGET: usize = 400 * 1024 * 1024;
/// A format the webview decodes is sent as it is up to this many tenths of the screen edge.
const AS_IS_RATIO_TENTHS: u64 = 13;
/// Waiting requests kept; older ones are dropped with 503.
const KEEP_WAITING: usize = 6;
/// Long edge of the quick previews shown while flipping.
const QUICK_EDGE: u32 = 1280;
const QUICK_QUALITY: u8 = 80;
/// Quick previews kept (about 0.1-0.3 MB each).
const QUICK_BUDGET: usize = 64 * 1024 * 1024;
/// Waiting quick previews kept: all the neighbours the viewer warms, and a few more.
const KEEP_WAITING_QUICK: usize = 24;
const FIT_QUALITY: u8 = 90;
const FULL_QUALITY: u8 = 95;
const BG: [u8; 3] = [0x0e, 0x0e, 0x0f];

/// (path, edge or 0 for full resolution, page, file modified ms): a changed file is decoded again.
type Key = (PathBuf, u32, u32, i64);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Picture {
    pub bytes: Arc<Vec<u8>>,
    pub mime: &'static str,
}

/// An LRU bounded by total bytes instead of entries.
pub(crate) struct ByteLru<K: Hash + Eq> {
    inner: Mutex<(LruCache<K, Picture>, usize)>,
    budget: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<K: Hash + Eq> ByteLru<K> {
    pub fn new(budget: usize) -> Self {
        ByteLru { inner: Mutex::new((LruCache::unbounded(), 0)), budget }
    }

    pub fn get(&self, k: &K) -> Option<Picture> {
        lock(&self.inner).0.get(k).cloned()
    }

    /// Keeps `v` unless it alone would take more than half the budget; evicts the least recently
    /// used until the total fits.
    pub fn put(&self, k: K, v: Picture) {
        let size = v.bytes.len();
        if size > self.budget / 2 {
            return;
        }
        let mut g = lock(&self.inner);
        let (map, total) = &mut *g;
        if let Some(old) = map.put(k, v) {
            *total -= old.bytes.len();
        }
        *total += size;
        while *total > self.budget {
            match map.pop_lru() {
                Some((_, old)) => *total -= old.bytes.len(),
                None => break,
            }
        }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        lock(&self.inner).1
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        lock(&self.inner).0.len()
    }
}

/// Why a picture could not be made.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ViewError {
    Media(MediaError),
    /// Dropped while waiting: newer requests came in (the user moved on).
    Busy,
}

impl From<MediaError> for ViewError {
    fn from(e: MediaError) -> Self {
        ViewError::Media(e)
    }
}

/// Decode slots, newest waiter first; waiters beyond the newest `keep` are dropped.
pub(crate) struct Slots {
    state: Mutex<SlotState>,
    cv: Condvar,
    max: usize,
    keep: usize,
}

#[derive(Default)]
struct SlotState {
    running: usize,
    /// Tickets in arrival order.
    waiting: Vec<u64>,
    dropped: HashSet<u64>,
    next: u64,
}

pub(crate) struct SlotGuard<'a>(&'a Slots);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).running -= 1;
        self.0.cv.notify_all();
    }
}

impl Slots {
    pub fn new(max: usize, keep: usize) -> Slots {
        Slots { state: Mutex::new(SlotState::default()), cv: Condvar::new(), max: max.max(1), keep: keep.max(1) }
    }

    pub fn acquire(&self) -> Result<SlotGuard<'_>, ViewError> {
        let mut s = lock(&self.state);
        let ticket = s.next;
        s.next += 1;
        s.waiting.push(ticket);
        while s.waiting.len() > self.keep {
            let old = s.waiting.remove(0);
            s.dropped.insert(old);
            self.cv.notify_all();
        }
        loop {
            if s.dropped.remove(&ticket) {
                return Err(ViewError::Busy);
            }
            if s.running < self.max && s.waiting.last() == Some(&ticket) {
                s.waiting.pop();
                s.running += 1;
                // The next newest may also fit into a free slot.
                self.cv.notify_all();
                return Ok(SlotGuard(self));
            }
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Identical requests that arrive while one is being made share its result.
pub(crate) struct Coalesce<K, V> {
    map: Mutex<HashMap<K, Arc<Pending<V>>>>,
}

struct Pending<V> {
    done: Mutex<Option<V>>,
    cv: Condvar,
}

impl<K: Hash + Eq + Clone, V: Clone> Coalesce<K, V> {
    pub fn new() -> Self {
        Coalesce { map: Mutex::new(HashMap::new()) }
    }

    /// Runs `make` unless the same key is already running; then waits for that result. `make`
    /// must not panic (callers catch panics inside it).
    pub fn run(&self, key: K, make: impl FnOnce() -> V) -> V {
        let (pending, leader) = {
            let mut map = lock(&self.map);
            match map.get(&key) {
                Some(p) => (p.clone(), false),
                None => {
                    let p = Arc::new(Pending { done: Mutex::new(None), cv: Condvar::new() });
                    map.insert(key.clone(), p.clone());
                    (p, true)
                }
            }
        };
        if leader {
            let v = make();
            *lock(&pending.done) = Some(v.clone());
            lock(&self.map).remove(&key);
            pending.cv.notify_all();
            return v;
        }
        let mut done = lock(&pending.done);
        loop {
            if let Some(v) = done.as_ref() {
                return v.clone();
            }
            done = pending.cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Animation frames kept (lossless PNG; stepping back and forth reuses them).
const FRAME_BUDGET: usize = 96 * 1024 * 1024;
/// Frames decoded and kept around the one asked for, behind and ahead of it.
const FRAMES_BEHIND: u32 = 12;
const FRAMES_AHEAD: u32 = 12;
/// The page slot of a frame's key: frames never share a key (or a decode) with a page's picture.
const FRAME_PAGE: u32 = u32::MAX;

/// Caches and scheduling of the `/view` route (part of the protocol state).
pub struct ViewCaches {
    quick: ByteLru<Key>,
    fit: ByteLru<Key>,
    full: ByteLru<Key>,
    /// (path, frame index, FRAME_PAGE, modified ms).
    frames: ByteLru<Key>,
    jobs: Coalesce<Key, Result<Picture, ViewError>>,
    slots: Slots,
    /// Quick previews never wait behind the large ones.
    quick_slots: Slots,
}

impl ViewCaches {
    pub fn new() -> ViewCaches {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        ViewCaches {
            quick: ByteLru::new(QUICK_BUDGET),
            fit: ByteLru::new(FIT_BUDGET),
            full: ByteLru::new(FULL_BUDGET),
            frames: ByteLru::new(FRAME_BUDGET),
            jobs: Coalesce::new(),
            slots: Slots::new((cores / 2).max(2), KEEP_WAITING),
            quick_slots: Slots::new((cores / 2).max(2), KEEP_WAITING_QUICK),
        }
    }
}

#[cfg(test)]
impl ViewCaches {
    /// Caches whose frame budget is `frames` bytes (to test what does not fit).
    pub(crate) fn with_frame_budget(frames: usize) -> ViewCaches {
        ViewCaches { frames: ByteLru::new(frames), ..ViewCaches::new() }
    }
}

impl Default for ViewCaches {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// The file's own bytes; the webview decodes them.
    File,
    /// A Rust display preview at the screen's edge.
    Fit,
    /// The whole image decoded in Rust (formats the webview cannot decode).
    Full,
}

/// Formats WebView2 decodes itself.
pub(crate) fn webview_decodes(format: &str) -> bool {
    matches!(format, "jpg" | "png" | "webp" | "gif" | "bmp" | "avif")
}

/// How a picture of `format` with long edge `long` is served for a screen edge of `edge` px.
pub(crate) fn plan(format: &str, long: u32, animated: bool, edge: u32, full: bool) -> Plan {
    if webview_decodes(format) {
        let small = long as u64 * 10 <= edge as u64 * AS_IS_RATIO_TENTHS;
        if full || animated || format == "gif" || small {
            return Plan::File;
        }
        return Plan::Fit;
    }
    if full {
        Plan::Full
    } else {
        Plan::Fit
    }
}

pub(crate) fn mime_of(format: &str) -> &'static str {
    match format {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    }
}

/// JPEG for opaque pictures, PNG (fast) when any pixel is transparent; `icc` (the source's
/// non-sRGB profile, see `icc`) goes in, so the webview colour-manages it like the original.
pub(crate) fn encode_picture(img: &RgbaImage, quality: u8, icc: Option<&[u8]>) -> Result<Picture, MediaError> {
    if img.as_raw().chunks_exact(4).all(|p| p[3] == 255) {
        let jpeg = encode_jpeg(img, quality, BG);
        let jpeg = match icc {
            Some(icc) => crate::icc::embed_in_jpeg(jpeg, icc),
            None => jpeg,
        };
        return Ok(Picture { bytes: Arc::new(jpeg), mime: "image/jpeg" });
    }
    Ok(Picture { bytes: Arc::new(encode_png_fast_icc(img, icc)?), mime: "image/png" })
}

/// PNG with the fastest settings (screenshots and transparent previews).
pub(crate) fn encode_png_fast(img: &RgbaImage) -> Result<Vec<u8>, MediaError> {
    encode_png_fast_icc(img, None)
}

/// [`encode_png_fast`] with a colour profile (iCCP).
pub(crate) fn encode_png_fast_icc(img: &RgbaImage, icc: Option<&[u8]>) -> Result<Vec<u8>, MediaError> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;
    let mut out = Vec::new();
    let mut enc = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    if let Some(icc) = icc {
        enc.set_icc_profile(icc.to_vec()).map_err(|e| MediaError::Decode(format!("png colour profile: {e}")))?;
    }
    enc.write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .map_err(|e| MediaError::Decode(format!("png encode: {e}")))?;
    Ok(out)
}

/// Makes (or finds) the picture for `key`; `make` decodes it.
fn produce(
    caches: &ViewCaches,
    cache: &ByteLru<Key>,
    slots: &Slots,
    key: Key,
    make: impl FnOnce() -> Result<RgbaImage, MediaError>,
    quality: u8,
) -> Result<Picture, ViewError> {
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }
    caches.jobs.run(key.clone(), || {
        // A request that waited for an identical one finds it in the cache.
        if let Some(hit) = cache.get(&key) {
            return Ok(hit);
        }
        let _slot = slots.acquire()?;
        let made = catch_unwind(AssertUnwindSafe(|| {
            make().and_then(|img| encode_picture(&img, quality, crate::icc::display_profile(&key.0, key.2).as_deref()))
        }))
            .unwrap_or_else(|_| Err(MediaError::Decode(format!("decoder panicked on {}", key.0.display()))))?;
        cache.put(key, made.clone());
        Ok(made)
    })
}

pub(crate) fn serve_view(
    req: &http::Request<Vec<u8>>,
    caches: &ViewCaches,
    path: &Path,
    edge: u32,
    full: bool,
    page: u32,
) -> http::Response<Vec<u8>> {
    let md = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return crate::protocol::error_response(&MediaError::NotFound(path.display().to_string())),
        Err(e) => return crate::protocol::error_response(&e.into()),
    };
    let head = match crate::image_header::stored(path, page) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("lumen: media:// view header of {} failed: {e:?}", path.display());
            return crate::protocol::error_response(&e);
        }
    };
    let as_is = || match std::fs::read(path) {
        Ok(bytes) => Ok(Picture { bytes: Arc::new(bytes), mime: mime_of(head.format) }),
        Err(e) => Err(ViewError::Media(e.into())),
    };
    let result = match plan(head.format, head.w.max(head.h), head.animated, edge, full) {
        Plan::File => as_is(),
        Plan::Fit => match produce(caches, &caches.fit, &caches.slots, (path.to_path_buf(), edge, page, modified_ms(&md)), || decode_page_for_display(path, edge, page), FIT_QUALITY) {
            // A format the webview decodes itself (an AVIF on a PC without the Windows AV1
            // codec): the file goes as it is, as for a small one.
            Err(ViewError::Media(e)) if webview_decodes(head.format) => {
                eprintln!("lumen: media:// view preview of {} failed ({e:?}); sending the file", path.display());
                as_is()
            }
            other => other,
        },
        Plan::Full => produce(caches, &caches.full, &caches.slots, (path.to_path_buf(), 0, page, modified_ms(&md)), || decode_page_full(path, page).map(|(img, _)| img), FULL_QUALITY),
    };
    respond(req, path, result)
}

/// Whether a quick preview is worth making: not for what is sent as it is anyway (animations and
/// pictures hardly larger than the preview).
pub(crate) fn wants_quick(format: &str, long: u32, animated: bool) -> bool {
    plan(format, long, animated, QUICK_EDGE, false) == Plan::Fit
}

/// `/view/<path>?quick=1`: the small preview shown while the user flips through photos; 404 when
/// the picture itself is as cheap.
pub(crate) fn serve_quick(req: &http::Request<Vec<u8>>, caches: &ViewCaches, path: &Path, page: u32) -> http::Response<Vec<u8>> {
    let none = || crate::protocol::builder(404).header("Cache-Control", "no-store").body(Vec::new()).expect("static response is valid");
    let mtime = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => modified_ms(&m),
        // The picture's own request reports what is wrong with the file.
        _ => return none(),
    };
    let key = (path.to_path_buf(), QUICK_EDGE, page, mtime);
    if let Some(hit) = caches.quick.get(&key) {
        return respond(req, path, Ok(hit));
    }
    match crate::image_header::stored(path, page) {
        Ok(h) if wants_quick(h.format, h.w.max(h.h), h.animated) => {}
        _ => return none(),
    }
    match produce(caches, &caches.quick, &caches.quick_slots, key, || decode_page_quick(path, QUICK_EDGE, page), QUICK_QUALITY) {
        Err(ViewError::Media(_)) => none(),
        other => respond(req, path, other),
    }
}

/// Frame `index` of the animation at `path` (modified `mtime`): decoded from the start with the
/// frames around it, which are kept for the next steps.
pub(crate) fn frame_picture(caches: &ViewCaches, path: &Path, index: u32, mtime: i64) -> Result<Picture, ViewError> {
    let key: Key = (path.to_path_buf(), index, FRAME_PAGE, mtime);
    if let Some(hit) = caches.frames.get(&key) {
        return Ok(hit);
    }
    caches.jobs.run(key.clone(), || {
        if let Some(hit) = caches.frames.get(&key) {
            return Ok(hit);
        }
        let _slot = caches.slots.acquire()?;
        let keep = index.saturating_sub(FRAMES_BEHIND)..=index.saturating_add(FRAMES_AHEAD);
        // The frame asked for is returned as it was made: the frames after it (or its own size)
        // may push it out of the cache before the decode ends.
        let run = catch_unwind(AssertUnwindSafe(|| -> Result<Option<Picture>, MediaError> {
            let mut failed = None;
            let mut asked = None;
            crate::animation::decode_frames(path, keep, |i, img| {
                if failed.is_some() {
                    return;
                }
                match encode_png_fast(&img) {
                    Ok(png) => {
                        let pic = Picture { bytes: Arc::new(png), mime: "image/png" };
                        if i == index {
                            asked = Some(pic);
                        } else {
                            caches.frames.put((path.to_path_buf(), i, FRAME_PAGE, mtime), pic);
                        }
                    }
                    Err(e) => failed = Some(e),
                }
            })?;
            failed.map_or(Ok(asked), Err)
        }))
        .unwrap_or_else(|_| Err(MediaError::Decode(format!("animation decoder panicked on {}", path.display()))));
        let pic = run?.ok_or_else(|| ViewError::Media(MediaError::NotFound(format!("frame {} of {}", index + 1, path.display()))))?;
        // Put last, so it is the most recently used (kept when it fits).
        caches.frames.put(key, pic.clone());
        Ok(pic)
    })
}

/// `/view/<path>?frame=N`: one composited frame of an animation, as PNG.
pub(crate) fn serve_frame(req: &http::Request<Vec<u8>>, caches: &ViewCaches, path: &Path, index: u32) -> http::Response<Vec<u8>> {
    let mtime = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => modified_ms(&m),
        Ok(_) => return crate::protocol::error_response(&MediaError::NotFound(path.display().to_string())),
        Err(e) => return crate::protocol::error_response(&e.into()),
    };
    respond(req, path, frame_picture(caches, path, index, mtime))
}

fn respond(req: &http::Request<Vec<u8>>, path: &Path, result: Result<Picture, ViewError>) -> http::Response<Vec<u8>> {
    match result {
        Ok(p) => crate::protocol::with_cors(crate::protocol::builder(200), req)
            .header("Content-Type", p.mime)
            .body(Arc::try_unwrap(p.bytes).unwrap_or_else(|shared| shared.as_ref().clone()))
            .expect("static response is valid"),
        Err(ViewError::Busy) => crate::protocol::builder(503)
            .header("X-Lumen-Error", "busy")
            .body(Vec::new())
            .expect("static response is valid"),
        Err(ViewError::Media(e)) => {
            eprintln!("lumen: media:// view {} failed: {e:?}", path.display());
            crate::protocol::error_response(&e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn pic(n: usize) -> Picture {
        Picture { bytes: Arc::new(vec![0u8; n]), mime: "image/jpeg" }
    }

    #[test]
    fn plan_sends_small_web_formats_as_they_are() {
        assert_eq!(plan("jpg", 3000, false, 2560, false), Plan::File);
        assert_eq!(plan("jpg", 3328, false, 2560, false), Plan::File, "1.3x the screen");
        assert_eq!(plan("jpg", 3400, false, 2560, false), Plan::Fit);
        assert_eq!(plan("jpg", 8000, false, 2560, false), Plan::Fit);
        assert_eq!(plan("jpg", 8000, false, 2560, true), Plan::File);
        assert_eq!(plan("png", 9000, true, 2560, false), Plan::File, "APNG keeps its animation");
        assert_eq!(plan("gif", 9000, false, 2560, false), Plan::File);
        assert_eq!(plan("heic", 1000, false, 2560, false), Plan::Fit);
        assert_eq!(plan("heic", 8000, false, 2560, true), Plan::Full);
        assert_eq!(plan("jxl", 8000, false, 2560, false), Plan::Fit);
    }

    #[test]
    fn quick_previews_are_small_and_only_for_large_pictures() {
        assert!(wants_quick("jpg", 6000, false));
        assert!(!wants_quick("jpg", 1600, false), "the file itself is as cheap");
        assert!(!wants_quick("webp", 6000, true) && !wants_quick("gif", 6000, false));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        std::fs::write(&p, encode_jpeg(&RgbaImage::from_pixel(2600, 1300, image::Rgba([90, 60, 30, 255])), 80, BG)).unwrap();
        let req = http::Request::builder().uri("http://media.localhost/view").body(Vec::new()).unwrap();
        let caches = ViewCaches::new();
        let res = serve_quick(&req, &caches, &p, 0);
        assert_eq!(res.status(), 200);
        let img = image::load_from_memory(res.body()).unwrap();
        assert_eq!((img.width(), img.height()), (1280, 640));
        assert_eq!((caches.quick.len(), caches.fit.len()), (1, 0));
        // Nothing to say about a broken file: the picture's own request reports it.
        std::fs::write(&p, b"no picture").unwrap();
        assert_eq!(serve_quick(&req, &ViewCaches::new(), &p, 0).status(), 404);
    }

    #[test]
    fn byte_lru_keeps_to_its_budget() {
        let c: ByteLru<u32> = ByteLru::new(100);
        c.put(1, pic(40));
        c.put(2, pic(40));
        assert_eq!(c.bytes(), 80);
        c.get(&1); // 2 is now the least recently used
        c.put(3, pic(40));
        assert_eq!((c.len(), c.bytes()), (2, 80));
        assert!(c.get(&2).is_none() && c.get(&1).is_some() && c.get(&3).is_some());
        c.put(4, pic(60)); // more than half the budget: not kept
        assert!(c.get(&4).is_none());
        c.put(1, pic(10)); // replacing counts the new size only
        assert_eq!(c.bytes(), 50);
    }

    #[test]
    fn coalesce_shares_one_run() {
        let c: Arc<Coalesce<u32, usize>> = Arc::new(Coalesce::new());
        let runs = Arc::new(AtomicUsize::new(0));
        let hs: Vec<_> = (0..6)
            .map(|_| {
                let (c, runs) = (c.clone(), runs.clone());
                std::thread::spawn(move || {
                    c.run(7, || {
                        runs.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(150));
                        42
                    })
                })
            })
            .collect();
        for h in hs {
            assert_eq!(h.join().unwrap(), 42);
        }
        assert!(runs.load(Ordering::SeqCst) < 6, "identical requests share a run");
        // Done keys run again.
        assert_eq!(c.run(7, || 5), 5);
    }

    #[test]
    fn slots_run_newest_first_and_drop_old_waiters() {
        let slots = Arc::new(Slots::new(1, 2));
        let order = Arc::new(Mutex::new(Vec::new()));
        let busy = slots.acquire().unwrap();
        let mut hs = Vec::new();
        for i in 0..4 {
            let (waiting, order) = (slots.clone(), order.clone());
            hs.push(std::thread::spawn(move || {
                let r = waiting.acquire().map(|_g| lock(&order).push(i));
                r.is_ok()
            }));
            // Arrival order 0, 1, 2, 3: the next starts once this one has its ticket (`busy` has the first).
            while lock(&slots.state).next < i + 2 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        drop(busy);
        let ok: Vec<bool> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        // Only the newest two were kept; the newest ran first.
        assert_eq!(ok, vec![false, false, true, true]);
        assert_eq!(*lock(&order), vec![3, 2]);
    }

    #[test]
    fn a_web_format_rust_cannot_preview_is_sent_as_it_is() {
        // A large AVIF Windows cannot decode (boxes only here, like a PC without the AV1 codec).
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("big.avif");
        let bytes = crate::avif_header::tests::file(&[crate::avif_header::tests::ispe(8000, 6000)], &[1]);
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(plan("avif", 8000, false, 2560, false), Plan::Fit);
        let req = http::Request::builder().uri("http://media.localhost/view").body(Vec::new()).unwrap();
        let res = serve_view(&req, &ViewCaches::new(), &p, 2560, false, 0);
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["Content-Type"], "image/avif");
        assert_eq!(res.body(), &bytes);
        // A format the webview cannot decode still reports the failure.
        let jxl = dir.path().join("broken.jxl");
        std::fs::write(&jxl, b"\xff\x0a broken").unwrap();
        assert_ne!(serve_view(&req, &ViewCaches::new(), &jxl, 2560, false, 0).status(), 200);
    }

    #[test]
    fn the_frame_asked_for_is_returned_even_when_the_cache_cannot_hold_it() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.gif");
        crate::animation::tests::gif(&p, 30);
        let frame_png = frame_picture(&ViewCaches::new(), &p, 0, 1).unwrap().bytes.len();
        // No frame fits (each is more than half the budget).
        let none = ViewCaches::with_frame_budget(frame_png);
        let f = frame_picture(&none, &p, 5, 1).unwrap();
        assert_eq!(image::load_from_memory(&f.bytes).unwrap().to_rgba8().get_pixel(0, 0)[0], 50);
        assert_eq!(none.frames.len(), 0);
        // Room for about three: the frames after it would push it out; it is kept, as the newest.
        let few = ViewCaches::with_frame_budget(frame_png * 7 / 2);
        let f = frame_picture(&few, &p, 5, 1).unwrap();
        assert_eq!(image::load_from_memory(&f.bytes).unwrap().to_rgba8().get_pixel(0, 0)[0], 50);
        assert!(few.frames.get(&(p.clone(), 5, FRAME_PAGE, 1)).is_some());
    }

    #[test]
    fn animation_frames_are_served_and_kept_around_the_one_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.gif");
        crate::animation::tests::gif(&p, 30);
        let caches = ViewCaches::new();
        let f = frame_picture(&caches, &p, 3, 1).unwrap();
        assert_eq!(f.mime, "image/png");
        let img = image::load_from_memory(&f.bytes).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(0, 0)[0], 30);
        // Frames 0..=15 were kept; 15 comes from the cache, 29 is decoded on demand.
        let kept = caches.frames.len();
        assert_eq!(kept, 16);
        frame_picture(&caches, &p, 15, 1).unwrap();
        assert_eq!(caches.frames.len(), kept);
        frame_picture(&caches, &p, 29, 1).unwrap();
        assert!(caches.frames.len() > kept);
        assert!(matches!(frame_picture(&caches, &p, 30, 1), Err(ViewError::Media(MediaError::NotFound(_)))));
    }

    #[test]
    fn transparent_pictures_stay_png() {
        let opaque = RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]));
        assert_eq!(encode_picture(&opaque, 90, None).unwrap().mime, "image/jpeg");
        let clear = RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 10]));
        let p = encode_picture(&clear, 90, None).unwrap();
        assert_eq!(p.mime, "image/png");
        let back = image::load_from_memory(&p.bytes).unwrap().to_rgba8();
        assert_eq!(back.get_pixel(0, 0)[3], 10);
    }

    #[test]
    fn pictures_carry_the_sources_colour_profile() {
        use image::ImageDecoder;
        let p3 = crate::icc::tests::profile("Display P3", 0);
        let opaque = RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]));
        let jpeg = encode_picture(&opaque, 90, Some(&p3)).unwrap();
        let mut d = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(jpeg.bytes.as_ref().clone())).unwrap();
        assert_eq!(d.icc_profile().unwrap(), Some(p3.clone()));
        let clear = RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 10]));
        let png = encode_picture(&clear, 90, Some(&p3)).unwrap();
        let mut d = image::codecs::png::PngDecoder::new(std::io::Cursor::new(png.bytes.as_ref().clone())).unwrap();
        assert_eq!(d.icc_profile().unwrap(), Some(p3));
    }
}
