//! `media://` protocol: serves files (with ranges), thumbnails and decoded previews. No Tauri dependency.

use crate::decode::{decode_for_display, encode_jpeg};
use crate::scan::{classify, is_editable_image, modified_ms};
use crate::thumbs::ThumbCache;
use lru::LruCache;
use percent_encoding::percent_decode_str;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::http;

const MAX_CHUNK: u64 = 4 * 1024 * 1024;
const DEFAULT_EDGE: u32 = 1920;
/// Editor previews kept (about 0.5 MB each): flipping back and forth through a selection stays instant.
const PREVIEW_CAPACITY: usize = 40;
/// Encoded bytes the preview cache holds at most: a few zoomed (full-size) previews are tens of MB.
const PREVIEW_BYTES: usize = 160 * 1024 * 1024;
const PREVIEW_QUALITY: u8 = 90;
const PREVIEW_BG: [u8; 3] = [0x0e, 0x0e, 0x0f];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaRoute {
    /// A map picture (`/tile/z/x/y`), only while the photo map is open.
    Tile(u8, u32, u32),
    File(PathBuf),
    Thumb(PathBuf),
    /// The converted (MP4) copy of a video the webview cannot play.
    Video(PathBuf),
    /// The converted (FLAC) copy of a sound the webview cannot play.
    Audio(PathBuf),
    /// `srgb`: an editor preview (`cm=1`), converted to sRGB (`colour::show_in_srgb`). The viewer's
    /// previews are not: it shows pictures as before, and its HEIC folders get no extra work.
    Preview { path: PathBuf, edge: u32, srgb: bool },
    /// The viewer's picture (see `image_view`): as it is, a display preview, or `full` resolution.
    /// `quick` is the small preview shown while the user flips through photos.
    /// With `frame`, that composited frame of an animation (a paused GIF, WebP or APNG) instead.
    View { path: PathBuf, edge: u32, full: bool, quick: bool, page: u32, frame: Option<u32> },
    /// One frame of a video for the seek-bar preview, at `t_ds` tenths of a second.
    Frame { path: PathBuf, t_ds: u32 },
    /// A video's sheet of frames for scrubbing on its grid tile (hover_strip.rs).
    Hover(PathBuf),
    /// A sound's cover art, at most `edge` px (audio/cover.rs).
    Cover { path: PathBuf, edge: u32 },
    /// A sound's spectrogram as a `w` × `h` PNG (audio/spectrum.rs).
    Spectrum { path: PathBuf, w: u32, h: u32 },
    /// Sound track `stream` (absolute index) of a file, decoded: its sidecar file (FLAC or Opus),
    /// or with `wav` the WAV a lossless track is played as while it is decoded (`sound_stream`).
    Sound { path: PathBuf, stream: u32, wav: bool },
}

/// The value of `key` in a query string.
fn query_value<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
}

/// Parses `/<route>/<percent-encoded path>` plus an optional query string.
pub fn parse_route(uri_path: &str, query: Option<&str>) -> Option<MediaRoute> {
    let rest = uri_path.strip_prefix('/').unwrap_or(uri_path);
    let (route, encoded) = rest.split_once('/')?;
    if route == "tile" {
        return crate::map_tiles::parse(encoded).map(|(z, x, y)| MediaRoute::Tile(z, x, y));
    }
    let path = PathBuf::from(percent_decode_str(encoded).decode_utf8().ok()?.into_owned());
    if path.as_os_str().is_empty() {
        return None;
    }
    match route {
        "file" => Some(MediaRoute::File(path)),
        "thumb" => Some(MediaRoute::Thumb(path)),
        "video" => Some(MediaRoute::Video(path)),
        "hover" => Some(MediaRoute::Hover(path)),
        "frame" => {
            let t = query
                .and_then(|q| q.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == "t").and_then(|(_, v)| v.parse::<f64>().ok()))
                .filter(|t| t.is_finite() && *t >= 0.0)
                .unwrap_or(0.0);
            Some(MediaRoute::Frame { path, t_ds: (t * 10.0).min(u32::MAX as f64) as u32 })
        }
        "audio" => Some(MediaRoute::Audio(path)),
        "view" => {
            let param = |name: &str| query_value(query, name);
            let edge = param("edge").and_then(|v| v.parse::<u32>().ok()).unwrap_or(DEFAULT_EDGE).clamp(64, 16384);
            let page = param("page").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
            let frame = param("frame").and_then(|v| v.parse::<u32>().ok());
            Some(MediaRoute::View { path, edge, full: param("full") == Some("1"), quick: param("quick") == Some("1"), page, frame })
        }
        "cover" => Some(MediaRoute::Cover { edge: crate::audio::cover::parse_edge(query), path }),
        "spectrum" => {
            let (w, h) = crate::audio::spectrum::parse_size(query);
            Some(MediaRoute::Spectrum { path, w, h })
        }
        "sound" => {
            let stream = query_value(query, "s")?.parse::<u32>().ok()?;
            Some(MediaRoute::Sound { path, stream, wav: query_value(query, "w") == Some("1") })
        }
        "preview" => {
            let edge = query
                .and_then(|q| {
                    q.split('&')
                        .filter_map(|kv| kv.split_once('='))
                        .find(|(k, _)| *k == "edge")
                        .and_then(|(_, v)| v.parse::<u32>().ok())
                })
                .unwrap_or(DEFAULT_EDGE)
                .clamp(64, 8192);
            Some(MediaRoute::Preview { path, edge, srgb: query_value(query, "cm") == Some("1") })
        }
        _ => None,
    }
}

/// Parses a single `bytes=` range into inclusive (start, end), clamped to `len`.
pub fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        return Some((len.saturating_sub(n), len - 1));
    }
    let start: u64 = a.parse().ok()?;
    if start >= len {
        return None;
    }
    let end = if b.is_empty() { len - 1 } else { b.parse::<u64>().ok()?.min(len - 1) };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn normalize(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// The view `AllowList::set_folder` sets: the only one where a single folder is open.
pub const MAIN_VIEW: &str = "main";

#[derive(Default)]
struct AllowInner {
    /// The folder each view shows (view id, normalised folder): every pane on screen, and the
    /// panes of tabs in the background (their pictures must be there the moment a tab returns).
    folders: Vec<(String, String)>,
    files: HashSet<String>,
}

/// Paths the protocol may serve: files directly inside a folder some view shows, plus explicit
/// files.
#[derive(Default)]
pub struct AllowList {
    inner: Mutex<AllowInner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AllowList {
    pub fn new() -> AllowList {
        AllowList::default()
    }

    /// One open folder (`MAIN_VIEW`), for callers that have a single view.
    pub fn set_folder(&self, folder: PathBuf) {
        self.set_view_folder(MAIN_VIEW, folder);
    }

    /// `view` shows `folder` from now on; the folder it showed before is no longer allowed
    /// through it. Other views keep theirs.
    pub fn set_view_folder(&self, view: &str, folder: PathBuf) {
        let folder = normalize(&folder.to_string_lossy());
        let mut inner = lock(&self.inner);
        match inner.folders.iter_mut().find(|(id, _)| id == view) {
            Some(entry) => entry.1 = folder,
            None => inner.folders.push((view.to_string(), folder)),
        }
    }

    /// `view` is gone: its folder is allowed only while another view shows it too.
    pub fn close_view(&self, view: &str) {
        lock(&self.inner).folders.retain(|(id, _)| id != view);
    }

    pub fn allow_file(&self, file: PathBuf) {
        lock(&self.inner).files.insert(normalize(&file.to_string_lossy()));
    }

    /// Whether `dir` is a folder some view shows (not merely a folder inside one).
    pub fn is_open_folder(&self, dir: &Path) -> bool {
        let n = normalize(&dir.to_string_lossy());
        lock(&self.inner).folders.iter().any(|(_, folder)| *folder == n)
    }

    pub fn is_allowed(&self, path: &Path) -> bool {
        let n = normalize(&path.to_string_lossy());
        if n.split('\\').any(|c| c == "..") {
            return false;
        }
        let inner = lock(&self.inner);
        if inner.files.contains(&n) {
            return true;
        }
        match n.rsplit_once('\\') {
            Some((parent, _)) => inner.folders.iter().any(|(_, folder)| folder == parent),
            None => false,
        }
    }
}

/// (path, edge, file modified_ms): an externally changed file misses the cache and is re-decoded.
/// Path, edge (or frame time), modified time, converted to sRGB.
type PreviewKey = (PathBuf, u32, i64, bool);

/// LRU of decoded, JPEG-encoded previews, bounded by count and by bytes.
pub struct PreviewCache {
    inner: Mutex<LruCache<PreviewKey, Arc<Vec<u8>>>>,
    max_bytes: usize,
}

impl PreviewCache {
    pub fn new() -> PreviewCache {
        PreviewCache::with_capacity(PREVIEW_CAPACITY)
    }

    pub fn with_capacity(n: usize) -> PreviewCache {
        PreviewCache::bounded(n, PREVIEW_BYTES)
    }

    pub fn bounded(n: usize, max_bytes: usize) -> PreviewCache {
        PreviewCache { inner: Mutex::new(LruCache::new(NonZeroUsize::new(n.max(1)).expect("non-zero"))), max_bytes }
    }

    pub fn frames() -> PreviewCache {
        PreviewCache::with_capacity(FRAME_CAPACITY)
    }

    pub fn get(&self, key: &PreviewKey) -> Option<Arc<Vec<u8>>> {
        lock(&self.inner).get(key).cloned()
    }

    pub fn put(&self, key: PreviewKey, bytes: Arc<Vec<u8>>) {
        let mut cache = lock(&self.inner);
        cache.put(key, bytes);
        // The newest entry always stays, even alone over the budget.
        while cache.len() > 1 && cache.iter().map(|(_, v)| v.len()).sum::<usize>() > self.max_bytes {
            cache.pop_lru();
        }
    }

    pub fn len(&self) -> usize {
        lock(&self.inner).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for PreviewCache {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ProtocolState {
    /// Folder of the kept map pictures.
    pub map_tiles: PathBuf,
    pub allow: Arc<AllowList>,
    pub thumbs: Arc<ThumbCache>,
    pub previews: PreviewCache,
    pub videos: Arc<crate::video_cache::VideoCache>,
    pub audios: Arc<crate::video_cache::VideoCache>,
    /// Decoded sound tracks (multichannel FLAC/Opus sidecars).
    pub sounds: Arc<crate::sound_cache::SoundCache>,
    /// Seek-bar preview frames.
    pub frames: PreviewCache,
    /// The viewer's pictures (`/view`).
    pub images: crate::image_view::ViewCaches,
    /// One seek-bar frame decode per video at a time; the newest request wins.
    pub frame_jobs: crate::frames::FrameJobs,
    /// Sheets of frames for scrubbing a video on its grid tile.
    pub hover: Arc<crate::hover_strip::HoverStrips>,
}

fn content_type(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "opus" | "oga" => "audio/ogg",
        "weba" => "audio/webm",
        "m4b" => "audio/mp4",
        _ => "application/octet-stream",
    }
}

pub(crate) fn builder(status: u16) -> http::response::Builder {
    http::Response::builder().status(status)
}

fn plain(status: u16) -> http::Response<Vec<u8>> {
    builder(status).body(Vec::new()).expect("static response is valid")
}

fn ok_bytes(content_type: &str, bytes: Vec<u8>) -> http::Response<Vec<u8>> {
    builder(200)
        .header("Content-Type", content_type)
        .body(bytes)
        .expect("static response is valid")
}

/// Origins of the app's own pages: production (`tauri.localhost`) and `devUrl` in tauri.conf.json.
const APP_ORIGINS: [&str; 3] = ["http://tauri.localhost", "https://tauri.localhost", "http://localhost:1420"];

/// Previews are read back as pixels by the editor's WebGL canvas, and the app page is another
/// origin than media.localhost: without CORS the texture upload is refused (tainted image).
/// Only the app's own origins are allowed, so no other page in the webview can read them.
fn preview_bytes(origin: Option<&str>, bytes: Vec<u8>) -> http::Response<Vec<u8>> {
    // Previews of images with transparency are PNG (see `preview_encode`), the rest JPEG.
    let ctype = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { "image/png" } else { "image/jpeg" };
    let mut b = builder(200).header("Content-Type", ctype).header("Vary", "Origin");
    if let Some(o) = origin.filter(|o| APP_ORIGINS.contains(o)) {
        b = b.header("Access-Control-Allow-Origin", o);
    }
    b.body(bytes).expect("static response is valid")
}

/// Adds the CORS grant for the app's own origins (see [`preview_bytes`]): the viewer reads a video
/// frame or an image back as pixels for a screenshot.
pub(crate) fn with_cors(b: http::response::Builder, req: &http::Request<Vec<u8>>) -> http::response::Builder {
    let b = b.header("Vary", "Origin");
    match req.headers().get("origin").and_then(|v| v.to_str().ok()).filter(|o| APP_ORIGINS.contains(o)) {
        Some(o) => b.header("Access-Control-Allow-Origin", o),
        None => b,
    }
}

/// An error as a status the viewer can tell apart, with its kind in `X-Lumen-Error` (an <img>
/// cannot read either; the viewer asks `image_header` for the reason).
pub(crate) fn error_response(e: &crate::error::MediaError) -> http::Response<Vec<u8>> {
    use crate::error::MediaError as E;
    let (status, kind) = match e {
        E::NotFound(_) => (404, "not-found"),
        E::AccessDenied(_) => (403, "access-denied"),
        E::Unsupported(_) => (415, "unsupported"),
        E::HeifExtensionMissing => (415, "heif-extension"),
        E::RawExtensionMissing => (415, "raw-extension"),
        E::Decode(_) => (422, "decode"),
        E::InUse(_) => (423, "in-use"),
        E::OnlineOnly(_) => (409, "online-only"),
        E::Io(_) | E::DiskFull => (500, "io"),
    };
    builder(status).header("X-Lumen-Error", kind).body(Vec::new()).expect("static response is valid")
}

fn serve_file(req: &http::Request<Vec<u8>>, path: &Path) -> http::Response<Vec<u8>> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ctype = content_type(&ext);
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return plain(404),
        Err(e) => {
            eprintln!("media:// open {} failed: {e}", path.display());
            return plain(500);
        }
    };
    let len = match file.metadata() {
        Ok(m) if m.is_file() => m.len(),
        Ok(_) => return plain(404),
        Err(e) => {
            eprintln!("media:// stat {} failed: {e}", path.display());
            return plain(500);
        }
    };
    let range = req.headers().get("range").and_then(|v| v.to_str().ok());
    let Some(range) = range else {
        let mut body = Vec::with_capacity(len as usize);
        if let Err(e) = file.read_to_end(&mut body) {
            eprintln!("media:// read {} failed: {e}", path.display());
            return plain(500);
        }
        return with_cors(builder(200), req)
            .header("Content-Type", ctype)
            .header("Accept-Ranges", "bytes")
            .body(body)
            .expect("static response is valid");
    };
    let Some((start, end)) = parse_range(range, len) else {
        return builder(416)
            .header("Content-Range", format!("bytes */{len}"))
            .body(Vec::new())
            .expect("static response is valid");
    };
    let end = end.min(start + MAX_CHUNK - 1);
    let mut body = vec![0u8; (end - start + 1) as usize];
    let read = file.seek(SeekFrom::Start(start)).and_then(|_| file.read_exact(&mut body));
    if let Err(e) = read {
        eprintln!("media:// range read {} failed: {e}", path.display());
        return plain(500);
    }
    with_cors(builder(206), req)
        .header("Content-Type", ctype)
        .header("Accept-Ranges", "bytes")
        .header("Content-Range", format!("bytes {start}-{end}/{len}"))
        .body(body)
        .expect("static response is valid")
}

fn serve_preview(
    req: &http::Request<Vec<u8>>,
    state: &ProtocolState,
    path: &Path,
    edge: u32,
    srgb: bool,
) -> http::Response<Vec<u8>> {
    let origin = req.headers().get("Origin").and_then(|v| v.to_str().ok());
    let Some((_, ext)) = classify(path) else {
        return plain(404);
    };
    // Editable images, plus what only a decode can show (TIFF, camera raw).
    if !is_editable_image(&ext) && !crate::scan::needs_decoded_preview(&ext) {
        return plain(404);
    }
    let md = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return plain(404),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return plain(404),
        Err(e) => {
            eprintln!("media:// stat {} failed: {e}", path.display());
            return plain(500);
        }
    };
    let key = (path.to_path_buf(), edge, modified_ms(&md), srgb);
    if let Some(hit) = state.previews.get(&key) {
        return preview_bytes(origin, hit.as_ref().clone());
    }
    match decode_for_display(path, edge) {
        Ok(mut img) => {
            if srgb {
                crate::edit::colour::show_in_srgb(path, &mut img);
            }
            let bytes = Arc::new(preview_encode(&img));
            state.previews.put(key, bytes.clone());
            preview_bytes(origin, bytes.as_ref().clone())
        }
        Err(e) => {
            eprintln!("media:// preview {} failed: {e:?}", path.display());
            error_response(&e)
        }
    }
}

/// An editor preview: JPEG for opaque images; PNG (fast deflate) when any pixel is transparent,
/// so the editor shows the alpha the saved file keeps (a JPEG would flatten it onto the app
/// background).
fn preview_encode(img: &image::RgbaImage) -> Vec<u8> {
    if img.as_raw().chunks_exact(4).all(|p| p[3] == 255) {
        return encode_jpeg(img, PREVIEW_QUALITY, PREVIEW_BG);
    }
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;
    let mut out = Vec::new();
    let enc = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    match enc.write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8) {
        Ok(()) => out,
        Err(e) => {
            eprintln!("lumen: PNG preview failed ({e}); sending it flattened as JPEG");
            encode_jpeg(img, PREVIEW_QUALITY, PREVIEW_BG)
        }
    }
}

/// Width of seek-bar preview frames.
const FRAME_WIDTH: u32 = 240;
/// Preview frames kept (about 10 KB each).
const FRAME_CAPACITY: usize = 400;

fn serve_frame(state: &ProtocolState, path: &Path, t_ds: u32) -> http::Response<Vec<u8>> {
    let md = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return plain(404),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return plain(404),
        Err(e) => {
            eprintln!("media:// frame stat {} failed: {e}", path.display());
            return plain(500);
        }
    };
    let key = (path.to_path_buf(), t_ds, modified_ms(&md), false);
    if let Some(hit) = state.frames.get(&key) {
        return ok_bytes("image/jpeg", hit.as_ref().clone());
    }
    let seconds = t_ds as f64 / 10.0;
    let modified = modified_ms(&md);
    let decoded = state.frame_jobs.run(path, |overtaken| decode_frame(state, path, modified, seconds, overtaken));
    let bytes = match decoded {
        Some(Ok(bytes)) => bytes,
        // A newer frame of this video was asked for: this one is no longer shown anywhere.
        None | Some(Err(FrameError::Overtaken)) => return plain(503),
        Some(Err(FrameError::Failed)) => return plain(500),
    };
    let bytes = Arc::new(bytes);
    state.frames.put(key, bytes.clone());
    ok_bytes("image/jpeg", bytes.as_ref().clone())
}

enum FrameError {
    /// A newer frame of the video was asked for (FFmpeg was stopped).
    Overtaken,
    /// Logged where it happened.
    Failed,
}

/// The JPEG of one preview frame: Media Foundation first (fast, in-process) unless it already
/// failed on this video, FFmpeg for what Windows can't decode. HEVC goes to FFmpeg first: Windows
/// takes over a second to get going on a 4K film, for every frame; FFmpeg takes about a seventh of that.
fn decode_frame(state: &ProtocolState, path: &Path, modified: i64, seconds: f64, overtaken: &dyn Fn() -> bool) -> Result<Vec<u8>, FrameError> {
    let has_ffmpeg = crate::ffmpeg::tools().is_some();
    if has_ffmpeg
        && state.frame_jobs.ffmpeg_first(path, modified, || {
            crate::video_info::video_info(path).is_ok_and(|info| crate::hover_strip::ffmpeg_first(info.video_codec.as_deref()))
        })
    {
        match crate::ffmpeg::key_frame_jpeg(path, seconds, FRAME_WIDTH, overtaken) {
            Ok(bytes) => return Ok(bytes),
            Err(crate::transcode::TranscodeError::Cancelled) => return Err(FrameError::Overtaken),
            // Windows and then the exact frame are tried below.
            Err(crate::transcode::TranscodeError::Failed(e)) => eprintln!("media:// frame {} at {seconds}s: FFmpeg failed: {e:?}", path.display()),
        }
    }
    let mf_error = if state.frame_jobs.mf_failed(path, modified) {
        None
    } else {
        match crate::video_info::frame_at(path, seconds, FRAME_WIDTH) {
            Ok(img) => return Ok(encode_jpeg(&img, 80, PREVIEW_BG)),
            Err(e) => {
                state.frame_jobs.set_mf_failed(path, modified);
                Some(e)
            }
        }
    };
    if !has_ffmpeg {
        eprintln!("media:// frame {} at {seconds}s failed: {mf_error:?}", path.display());
        return Err(FrameError::Failed);
    }
    match crate::ffmpeg::frame_jpeg(path, seconds, FRAME_WIDTH, overtaken) {
        Ok(bytes) => Ok(bytes),
        Err(crate::transcode::TranscodeError::Cancelled) => Err(FrameError::Overtaken),
        Err(crate::transcode::TranscodeError::Failed(ff)) => {
            eprintln!("media:// frame {} at {seconds}s failed: Media Foundation: {mf_error:?}; FFmpeg: {ff:?}", path.display());
            Err(FrameError::Failed)
        }
    }
}

/// The file version a thumbnail URL names: `v=<modified_ms>-<size>-r<render version>` (see
/// `thumbUrl` in src/lib/mediaUrl.ts). Other `v` forms (plain cache busters) give None.
fn thumb_version(query: Option<&str>) -> Option<(i64, u64)> {
    let v = query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == "v")?.1;
    let mut parts = v.rsplitn(3, '-');
    let render = parts.next()?.strip_prefix('r')?.parse::<u32>().ok()?;
    let size = parts.next()?.parse::<u64>().ok()?;
    let modified = parts.next()?.parse::<i64>().ok()?;
    (render == crate::thumbs::RENDER_VERSION).then_some((modified, size))
}

/// The `e=<edge>` a thumbnail URL asks for (none: the normal 480 px thumbnail).
fn thumb_edge(query: Option<&str>) -> Option<u32> {
    query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == "e")?.1.parse().ok()
}

/// A sharp thumbnail for a large tile (`e=1024`), made on request. The URL must name the file
/// version; its bytes never change, so the webview keeps them.
fn serve_large_thumb(state: &ProtocolState, path: &Path, query: Option<&str>) -> http::Response<Vec<u8>> {
    let Some((modified, size)) = thumb_version(query) else {
        return plain(400);
    };
    let no_store = |status: u16| builder(status).header("Cache-Control", "no-store").body(Vec::new()).expect("static response is valid");
    match state.thumbs.large(path, size, modified) {
        Ok(bytes) => builder(200)
            .header("Content-Type", "image/jpeg")
            .header("Cache-Control", "max-age=31536000, immutable")
            .body(bytes)
            .expect("static response is valid"),
        Err(crate::error::MediaError::NotFound(_) | crate::error::MediaError::OnlineOnly(_)) => no_store(404),
        Err(e) => {
            eprintln!("media:// sharp thumbnail of {} failed: {e}", path.display());
            no_store(500)
        }
    }
}

/// A thumbnail. A URL naming the file version is answered from the cache without a stat of
/// the source and may be kept by the webview for good (that URL's bytes never change); other
/// URLs look the file up as it is now. Misses are never cached: the thumbnail may come soon.
fn serve_thumb(state: &ProtocolState, path: &Path, query: Option<&str>) -> http::Response<Vec<u8>> {
    if thumb_edge(query) == Some(crate::thumbs::LARGE_EDGE) {
        return serve_large_thumb(state, path, query);
    }
    if let Some((modified, size)) = thumb_version(query) {
        if let Some(bytes) = state.thumbs.get_version(path, size, modified) {
            return builder(200)
                .header("Content-Type", "image/jpeg")
                .header("Cache-Control", "max-age=31536000, immutable")
                .body(bytes)
                .expect("static response is valid");
        }
    }
    match state.thumbs.get(path) {
        Some(bytes) => ok_bytes("image/jpeg", bytes),
        None => builder(404).header("Cache-Control", "no-store").body(Vec::new()).expect("static response is valid"),
    }
}

/// A map picture. Not kept by the webview (`no-store`): Settings > Storage clears the only copy.
fn serve_tile(state: &ProtocolState, at: (u8, u32, u32)) -> http::Response<Vec<u8>> {
    if !crate::photo_map::is_open() {
        return plain(403);
    }
    match crate::map_tiles::tile(&state.map_tiles, at) {
        Ok(png) => builder(200).header("Content-Type", "image/png").header("Cache-Control", "no-store").body(png).expect("static response is valid"),
        Err(e) => {
            eprintln!("media:// map tile failed: {e}");
            plain(503)
        }
    }
}

pub fn handle(req: &http::Request<Vec<u8>>, state: &ProtocolState) -> http::Response<Vec<u8>> {
    let Some(route) = parse_route(req.uri().path(), req.uri().query()) else {
        return plain(400);
    };
    let path = match &route {
        MediaRoute::Tile(z, x, y) => return serve_tile(state, (*z, *x, *y)),
        MediaRoute::File(p) | MediaRoute::Thumb(p) | MediaRoute::Video(p) | MediaRoute::Audio(p) | MediaRoute::Hover(p) => p,
        MediaRoute::Frame { path, .. } | MediaRoute::Sound { path, .. } => path,
        MediaRoute::Preview { path, .. } | MediaRoute::View { path, .. } => path,
        MediaRoute::Cover { path, .. } | MediaRoute::Spectrum { path, .. } => path,
    };
    if !state.allow.is_allowed(path) {
        return plain(403);
    }
    match &route {
        MediaRoute::Tile(..) => unreachable!("answered above"),
        MediaRoute::File(p) => serve_file(req, p),
        MediaRoute::Thumb(p) => serve_thumb(state, p, req.uri().query()),
        // 404 until `prepare_video` has made the copy.
        MediaRoute::Audio(p) => match state.audios.file_for(p) {
            Ok(copy) => serve_file(req, &copy),
            Err(crate::error::MediaError::NotFound(_)) => plain(404),
            Err(e) => {
                eprintln!("media:// audio {} failed: {e}", p.display());
                plain(500)
            }
        },
        MediaRoute::Video(p) => match state.videos.file_for(p) {
            Ok(copy) => serve_file(req, &copy),
            Err(crate::error::MediaError::NotFound(_)) => plain(404),
            Err(e) => {
                eprintln!("media:// video {} failed: {e}", p.display());
                plain(500)
            }
        },
        MediaRoute::Sound { path, stream, wav: true } => crate::sound_stream::respond(req, &state.sounds, path, *stream),
        // 404 until `prepare_sound` has decoded the track.
        MediaRoute::Sound { path, stream, wav: false } => match state.sounds.file_for(path, *stream) {
            Ok(Some(copy)) => serve_file(req, &copy),
            Ok(None) | Err(crate::error::MediaError::NotFound(_)) => plain(404),
            Err(e) => {
                eprintln!("media:// sound {} stream {stream} failed: {e}", path.display());
                plain(500)
            }
        },
        MediaRoute::Preview { path, edge, srgb } => serve_preview(req, state, path, *edge, *srgb),
        MediaRoute::View { path, frame: Some(i), .. } => crate::image_view::serve_frame(req, &state.images, path, *i),
        MediaRoute::View { path, quick: true, page, frame: None, .. } => crate::image_view::serve_quick(req, &state.images, path, *page),
        MediaRoute::View { path, edge, full, page, frame: None, .. } => crate::image_view::serve_view(req, &state.images, path, *edge, *full, *page),
        MediaRoute::Frame { path, t_ds } => serve_frame(state, path, *t_ds),
        MediaRoute::Hover(p) => crate::hover_strip::serve(&state.hover, p, req.uri().query()),
        MediaRoute::Cover { path, edge } => match crate::audio::cover::cover_jpeg(path, *edge) {
            Ok(bytes) => ok_bytes("image/jpeg", bytes.as_ref().clone()),
            Err(crate::error::MediaError::NotFound(_)) => plain(404),
            Err(e) => {
                eprintln!("media:// cover {} failed: {e}", path.display());
                plain(500)
            }
        },
        MediaRoute::Spectrum { path, w, h } => match crate::audio::spectrum::spectrum(path).and_then(|s| crate::audio::spectrum::render_png(&s.levels, *w, *h)) {
            Ok(png) => ok_bytes("image/png", png),
            Err(crate::error::MediaError::Io(m)) if m == "cancelled" => plain(404),
            Err(e) => {
                eprintln!("media:// spectrum {} failed: {e}", path.display());
                plain(500)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_route_grants_cors_to_app_origins_only() {
        let dir = std::env::temp_dir().join(format!("lumen-cors-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        std::fs::write(&file, b"0123456789").unwrap();
        let get = |origin: Option<&str>, range: Option<&str>| {
            let mut b = http::Request::builder().uri("http://media.localhost/file/x");
            if let Some(o) = origin {
                b = b.header("Origin", o);
            }
            if let Some(r) = range {
                b = b.header("Range", r);
            }
            serve_file(&b.body(Vec::new()).unwrap(), &file)
        };
        let acao = |r: &http::Response<Vec<u8>>| r.headers().get("Access-Control-Allow-Origin").map(|v| v.to_str().unwrap().to_string());
        assert_eq!(acao(&get(Some("http://tauri.localhost"), None)).as_deref(), Some("http://tauri.localhost"));
        let part = get(Some("http://tauri.localhost"), Some("bytes=0-3"));
        assert_eq!(part.status(), 206);
        assert_eq!(acao(&part).as_deref(), Some("http://tauri.localhost"));
        assert_eq!(acao(&get(Some("http://evil.example"), None)), None);
        assert_eq!(acao(&get(None, None)), None);
        assert_eq!(get(None, None).headers().get("Vary").unwrap(), "Origin");
        let _ = std::fs::remove_dir_all(&dir);
    }
    use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

    const JS_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');

    fn state_with(folder: &Path) -> ProtocolState {
        let allow = Arc::new(AllowList::new());
        allow.set_folder(folder.to_path_buf());
        let thumbs_dir = folder.join("thumbs-cache-unused");
        ProtocolState {
            map_tiles: folder.join("map-cache-unused"),
            allow,
            thumbs: Arc::new(ThumbCache::new(thumbs_dir)),
            previews: PreviewCache::new(),
            frames: PreviewCache::frames(),
            images: crate::image_view::ViewCaches::new(),
            frame_jobs: crate::frames::FrameJobs::new(),
            hover: Arc::new(crate::hover_strip::HoverStrips::new(folder.join("hover-cache-unused"))),
            videos: Arc::new(crate::video_cache::VideoCache::new(folder.join("video-cache-unused"))),
            audios: Arc::new(crate::video_cache::VideoCache::audio(folder.join("audio-cache-unused"))),
            sounds: Arc::new(crate::sound_cache::SoundCache::new(folder.join("sound-cache"))),
        }
    }

    fn get(route: &str, path: &Path, range: Option<&str>) -> http::Request<Vec<u8>> {
        let enc = utf8_percent_encode(&path.to_string_lossy(), JS_COMPONENT).to_string();
        let mut b = http::Request::builder().uri(format!("http://media.localhost/{route}/{enc}"));
        if let Some(r) = range {
            b = b.header("Range", r);
        }
        b.body(Vec::new()).unwrap()
    }

    #[test]
    fn route_roundtrips_unicode_and_special_chars() {
        let original = "C:\\Ferie 2026 #2\\\u{e6}\u{f8}\u{e5} 100%.jpg";
        let enc = utf8_percent_encode(original, JS_COMPONENT).to_string();
        let uri_path = format!("/file/{enc}");
        assert_eq!(parse_route(&uri_path, None), Some(MediaRoute::File(PathBuf::from(original))));
        // A cache-busting `?v=` on a file route is ignored.
        assert_eq!(
            parse_route(&uri_path, Some("v=123")),
            Some(MediaRoute::File(PathBuf::from(original)))
        );
        assert_eq!(
            parse_route(&format!("/thumb/{enc}"), None),
            Some(MediaRoute::Thumb(PathBuf::from(original)))
        );
        assert_eq!(
            parse_route(&format!("/preview/{enc}"), Some("edge=1280&v=3")),
            Some(MediaRoute::Preview { path: PathBuf::from(original), edge: 1280, srgb: false })
        );
        assert_eq!(
            parse_route(&format!("/preview/{enc}"), Some("edge=1280&v=3&a=1&cm=1")),
            Some(MediaRoute::Preview { path: PathBuf::from(original), edge: 1280, srgb: true })
        );
    }

    #[test]
    fn preview_cache_keeps_to_its_byte_budget() {
        let cache = PreviewCache::bounded(10, 100);
        let key = |i: u32| (PathBuf::from(format!("{i}.jpg")), 2560, 0, false);
        for i in 0..3 {
            cache.put(key(i), Arc::new(vec![0; 40]));
        }
        // 120 bytes > 100: the oldest went.
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&key(0)).is_none() && cache.get(&key(2)).is_some());
        cache.put(key(9), Arc::new(vec![0; 500]));
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key(9)).is_some());
    }

    #[test]
    fn preview_edge_default_and_clamp() {
        let edge = |q: Option<&str>| match parse_route("/preview/a.heic", q) {
            Some(MediaRoute::Preview { edge, .. }) => edge,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(edge(None), 1920);
        assert_eq!(edge(Some("edge=1")), 64);
        assert_eq!(edge(Some("edge=99999")), 8192);
        assert_eq!(edge(Some("edge=abc")), 1920);
        assert_eq!(parse_route("/bogus/a", None), None);
    }

    #[test]
    fn transparent_preview_keeps_its_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("logo.png");
        image::RgbaImage::from_fn(16, 16, |x, _| image::Rgba([0, 0, 0, if x < 8 { 0 } else { 255 }])).save(&file).unwrap();
        let state = state_with(dir.path());
        let resp = handle(&get("preview", &file, None), &state);
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()["Content-Type"], "image/png");
        let back = image::load_from_memory(resp.body()).unwrap().into_rgba8();
        assert_eq!(back.get_pixel(2, 2)[3], 0);
        assert_eq!(back.get_pixel(12, 2).0, [0, 0, 0, 255]);
        // From the cache too.
        assert_eq!(handle(&get("preview", &file, None), &state).headers()["Content-Type"], "image/png");
    }

    #[test]
    fn wide_gamut_editor_preview_is_shown_in_srgb_and_the_viewers_is_not() {
        use crate::edit::encode::OutputFormat;
        use crate::edit::metadata::{embed, SourceMeta};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p3.png");
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 100, 80, 255]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let meta = SourceMeta { icc: Some(p3), ..SourceMeta::default() };
        std::fs::write(&file, embed(png, OutputFormat::Png, &meta).unwrap()).unwrap();
        let state = state_with(dir.path());
        let pixel = |query: &str| {
            let mut req = get("preview", &file, None);
            *req.uri_mut() = format!("{}?{query}", req.uri()).parse().unwrap();
            let resp = handle(&req, &state);
            assert_eq!(resp.status(), 200);
            *image::load_from_memory(resp.body()).unwrap().into_rgba8().get_pixel(4, 4)
        };
        // The editor's preview: the same colour in sRGB numbers is redder (P3's red is wider).
        let editor = pixel("edge=2560&a=1&cm=1");
        assert!(editor[0] > 210, "{editor:?}");
        // The viewer's (no `cm`): the file's own numbers, as before, and a cache entry of its own.
        let viewer = pixel("edge=2560");
        assert!(viewer[0].abs_diff(200) <= 3, "{viewer:?}");
        assert_eq!(state.previews.len(), 2);
        assert_eq!(pixel("edge=2560&a=1&cm=1"), editor);
    }

    #[test]
    fn preview_serves_png_and_rekeys_on_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p.png");
        image::RgbaImage::from_pixel(32, 16, image::Rgba([200, 30, 30, 255])).save(&file).unwrap();
        let state = state_with(dir.path());
        let mut req = get("preview", &file, None);
        *req.uri_mut() = format!("{}?edge=2560", req.uri()).parse().unwrap();
        req.headers_mut().insert("Origin", "http://tauri.localhost".parse().unwrap());
        let resp = handle(&req, &state);
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()["Content-Type"], "image/jpeg");
        // WebGL needs CORS-clean pixels: the app's origin is echoed back.
        assert_eq!(resp.headers()["Access-Control-Allow-Origin"], "http://tauri.localhost");
        assert_eq!(resp.headers()["Vary"], "Origin");
        assert_eq!(state.previews.len(), 1);
        req.headers_mut().insert("Origin", "http://localhost:1420".parse().unwrap());
        let cached = handle(&req, &state);
        assert_eq!(cached.status(), 200);
        assert_eq!(cached.headers()["Access-Control-Allow-Origin"], "http://localhost:1420");
        // A foreign page, or no Origin at all, gets no CORS grant.
        req.headers_mut().insert("Origin", "https://evil.example".parse().unwrap());
        let foreign = handle(&req, &state);
        assert_eq!(foreign.status(), 200);
        assert!(foreign.headers().get("Access-Control-Allow-Origin").is_none());
        req.headers_mut().remove("Origin");
        assert!(handle(&req, &state).headers().get("Access-Control-Allow-Origin").is_none());
        assert_eq!(state.previews.len(), 1);
        let f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)).unwrap();
        drop(f);
        assert_eq!(handle(&req, &state).status(), 200);
        assert_eq!(state.previews.len(), 2);
        // Non-images stay 404.
        let vid = dir.path().join("v.mp4");
        std::fs::write(&vid, b"x").unwrap();
        assert_eq!(handle(&get("preview", &vid, None), &state).status(), 404);
    }

    #[test]
    fn view_route_parses_and_serves() {
        assert_eq!(
            parse_route("/view/a.heic", Some("edge=2560&v=3&full=1")),
            Some(MediaRoute::View { path: PathBuf::from("a.heic"), edge: 2560, full: true, quick: false, page: 0, frame: None })
        );
        assert_eq!(
            parse_route("/view/a.heic", None),
            Some(MediaRoute::View { path: PathBuf::from("a.heic"), edge: 1920, full: false, quick: false, page: 0, frame: None })
        );
        assert_eq!(
            parse_route("/view/a.tif", Some("edge=100&page=2")),
            Some(MediaRoute::View { path: PathBuf::from("a.tif"), edge: 100, full: false, quick: false, page: 2, frame: None })
        );
        assert_eq!(
            parse_route("/view/a.gif", Some("edge=100&v=1&frame=7")),
            Some(MediaRoute::View { path: PathBuf::from("a.gif"), edge: 100, full: false, quick: false, page: 0, frame: Some(7) })
        );
        let dir = tempfile::tempdir().unwrap();
        let state = state_with(dir.path());
        let req = |file: &Path, q: &str| {
            let mut r = get("view", file, None);
            *r.uri_mut() = format!("{}?{q}", r.uri()).parse().unwrap();
            r.headers_mut().insert("Origin", "http://tauri.localhost".parse().unwrap());
            r
        };
        // A small PNG is sent as it is, with its own type, also when it is named .jpg.
        let small = dir.path().join("s.jpg");
        image::RgbaImage::from_pixel(64, 32, image::Rgba([1, 2, 3, 128])).save_with_format(&small, image::ImageFormat::Png).unwrap();
        let r = handle(&req(&small, "edge=1000"), &state);
        assert_eq!((r.status().as_u16(), r.headers()["Content-Type"].to_str().unwrap()), (200, "image/png"));
        assert_eq!(r.body(), &std::fs::read(&small).unwrap());
        assert_eq!(r.headers()["Access-Control-Allow-Origin"], "http://tauri.localhost");
        // A large one gets a display preview that keeps its transparency.
        let big = dir.path().join("b.png");
        image::RgbaImage::from_pixel(800, 400, image::Rgba([1, 2, 3, 128])).save(&big).unwrap();
        let r = handle(&req(&big, "edge=200"), &state);
        assert_eq!((r.status().as_u16(), r.headers()["Content-Type"].to_str().unwrap()), (200, "image/png"));
        let shown = image::load_from_memory(r.body()).unwrap();
        assert_eq!((shown.width(), shown.height()), (200, 100));
        // full=1 of a web format is the file itself.
        let r = handle(&req(&big, "edge=200&full=1"), &state);
        assert_eq!(r.body(), &std::fs::read(&big).unwrap());
        // A JXL at full resolution is decoded in Rust (opaque: JPEG).
        let jxl = dir.path().join("j.jxl");
        let img = image::RgbaImage::from_pixel(300, 200, image::Rgba([10, 20, 30, 255]));
        let bytes = crate::edit::encode::encode(&img, crate::edit::encode::OutputFormat::Jxl, 90, &crate::edit::encode::EncodeMeta::default()).unwrap();
        std::fs::write(&jxl, bytes).unwrap();
        let r = handle(&req(&jxl, "edge=100&full=1"), &state);
        assert_eq!((r.status().as_u16(), r.headers()["Content-Type"].to_str().unwrap()), (200, "image/jpeg"));
        assert_eq!(image::load_from_memory(r.body()).unwrap().width(), 300);
        let r = handle(&req(&jxl, "edge=100"), &state);
        assert_eq!(image::load_from_memory(r.body()).unwrap().width(), 100);
        // TIFF pages are separate pictures.
        let tif = dir.path().join("t.tif");
        std::fs::write(&tif, crate::wic::test_files::tiff(&[(40, 20, [9, 9, 9]), (10, 30, [9, 9, 9])], None)).unwrap();
        let r = handle(&req(&tif, "edge=1000&page=1"), &state);
        assert_eq!(image::load_from_memory(r.body()).unwrap().height(), 30);
        let r = handle(&req(&tif, "edge=1000"), &state);
        assert_eq!(image::load_from_memory(r.body()).unwrap().height(), 20);
        assert_eq!(handle(&req(&tif, "edge=1000&page=9"), &state).status().as_u16(), 404);
        // Errors keep their kind.
        let junk = dir.path().join("junk.jpg");
        std::fs::write(&junk, b"not an image at all").unwrap();
        let r = handle(&req(&junk, "edge=100"), &state);
        assert_eq!((r.status().as_u16(), r.headers()["X-Lumen-Error"].to_str().unwrap()), (422, "decode"));
        let r = handle(&req(&dir.path().join("gone.jpg"), "edge=100"), &state);
        assert_eq!((r.status().as_u16(), r.headers()["X-Lumen-Error"].to_str().unwrap()), (404, "not-found"));
    }

    #[test]
    fn errors_map_to_statuses() {
        use crate::error::MediaError as E;
        let st = |e: E| {
            let r = error_response(&e);
            (r.status().as_u16(), r.headers()["X-Lumen-Error"].to_str().unwrap().to_string())
        };
        assert_eq!(st(E::HeifExtensionMissing), (415, "heif-extension".into()));
        assert_eq!(st(E::NotFound("x".into())), (404, "not-found".into()));
        assert_eq!(st(E::AccessDenied("x".into())), (403, "access-denied".into()));
        assert_eq!(st(E::Decode("x".into())), (422, "decode".into()));
        assert_eq!(st(E::Io("x".into())), (500, "io".into()));
    }

    #[test]
    fn range_parsing() {
        assert_eq!(parse_range("bytes=0-", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=100-199", 1000), Some((100, 199)));
        assert_eq!(parse_range("bytes=-200", 1000), Some((800, 999)));
        assert_eq!(parse_range("bytes=2000-", 1000), None);
        assert_eq!(parse_range("bytes=900-5000", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=5-2", 1000), None);
    }

    #[test]
    fn is_open_folder_matches_only_the_folder() {
        let a = AllowList::new();
        assert!(!a.is_open_folder(Path::new("C:\\x")));
        a.set_folder(PathBuf::from("C:\\Photos\\"));
        assert!(a.is_open_folder(Path::new("c:/photos")));
        assert!(!a.is_open_folder(Path::new("C:\\Photos\\sub")));
        assert!(!a.is_open_folder(Path::new("C:\\")));
    }

    #[test]
    fn every_view_allows_its_own_folder() {
        let a = AllowList::new();
        a.set_view_folder("left", PathBuf::from("C:\\Photos"));
        a.set_view_folder("right", PathBuf::from("D:\\Film\\"));
        assert!(a.is_open_folder(Path::new("c:/photos")) && a.is_open_folder(Path::new("D:\\Film")));
        assert!(a.is_allowed(Path::new("C:\\Photos\\a.jpg")) && a.is_allowed(Path::new("D:\\Film\\b.mp4")));
        // The left pane goes elsewhere: only its old folder closes.
        a.set_view_folder("left", PathBuf::from("C:\\Other"));
        assert!(!a.is_allowed(Path::new("C:\\Photos\\a.jpg")));
        assert!(a.is_allowed(Path::new("C:\\Other\\a.jpg")) && a.is_allowed(Path::new("D:\\Film\\b.mp4")));
        // Two views on one folder: it stays open until the last of them is gone.
        a.set_view_folder("left", PathBuf::from("D:\\Film"));
        a.close_view("right");
        assert!(a.is_open_folder(Path::new("D:\\Film")));
        a.close_view("left");
        a.close_view("left"); // closing twice is harmless
        assert!(!a.is_open_folder(Path::new("D:\\Film")) && !a.is_allowed(Path::new("D:\\Film\\b.mp4")));
    }

    #[test]
    fn allow_list_rules() {
        let a = AllowList::new();
        a.set_folder(PathBuf::from("C:/Photos/Trip/"));
        assert!(a.is_allowed(Path::new("C:\\Photos\\Trip\\a.jpg")));
        assert!(a.is_allowed(Path::new("c:\\photos\\TRIP\\a.jpg")));
        assert!(a.is_allowed(Path::new("C:/Photos/Trip/a.jpg")));
        assert!(!a.is_allowed(Path::new("C:\\Photos\\Trip\\sub\\a.jpg")));
        assert!(!a.is_allowed(Path::new("C:\\Photos\\Trip\\..\\secret.txt")));
        assert!(!a.is_allowed(Path::new("C:\\Other\\x.jpg")));
        a.allow_file(PathBuf::from("D:\\Elsewhere\\one.png"));
        assert!(a.is_allowed(Path::new("d:\\elsewhere\\ONE.png")));
        assert!(!a.is_allowed(Path::new("D:\\Elsewhere\\two.png")));
    }

    #[test]
    fn handle_returns_206_for_range() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clip.mp4");
        std::fs::write(&file, vec![7u8; 10_000]).unwrap();
        let state = state_with(dir.path());
        let resp = handle(&get("file", &file, Some("bytes=0-99")), &state);
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.body().len(), 100);
        assert_eq!(resp.headers()["Content-Range"], "bytes 0-99/10000");
        assert_eq!(resp.headers()["Accept-Ranges"], "bytes");
        assert_eq!(resp.headers()["Content-Type"], "video/mp4");
        let full = handle(&get("file", &file, None), &state);
        assert_eq!(full.status(), 200);
        assert_eq!(full.body().len(), 10_000);
        let bad = handle(&get("file", &file, Some("bytes=20000-")), &state);
        assert_eq!(bad.status(), 416);
    }

    #[test]
    fn handle_caps_range_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.mp4");
        std::fs::write(&file, vec![1u8; 5 * 1024 * 1024]).unwrap();
        let state = state_with(dir.path());
        let resp = handle(&get("file", &file, Some("bytes=0-")), &state);
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.body().len() as u64, MAX_CHUNK);
    }

    #[test]
    fn sound_route_needs_a_stream() {
        let original = "C:\\Film #1\\\u{e6}\u{f8}\u{e5} 100%.mkv";
        let enc = utf8_percent_encode(original, JS_COMPONENT).to_string();
        let route = |q: Option<&str>| parse_route(&format!("/sound/{enc}"), q);
        assert_eq!(route(Some("s=3&v=2")), Some(MediaRoute::Sound { path: PathBuf::from(original), stream: 3, wav: false }));
        assert_eq!(route(Some("v=2&s=0")), Some(MediaRoute::Sound { path: PathBuf::from(original), stream: 0, wav: false }));
        assert_eq!(route(Some("s=1&v=2&w=1")), Some(MediaRoute::Sound { path: PathBuf::from(original), stream: 1, wav: true }));
        assert_eq!(route(None), None);
        assert_eq!(route(Some("s=x")), None);
        assert_eq!(route(Some("s=-1")), None);
    }

    #[test]
    fn cover_and_spectrum_routes() {
        let song = r"C:\m\a b.flac";
        let enc = utf8_percent_encode(song, JS_COMPONENT).to_string();
        assert_eq!(
            parse_route(&format!("/spectrum/{enc}"), Some("w=600&h=200&v=3")),
            Some(MediaRoute::Spectrum { path: PathBuf::from(song), w: 600, h: 200 })
        );
        assert_eq!(parse_route(&format!("/cover/{enc}"), Some("edge=512")), Some(MediaRoute::Cover { path: PathBuf::from(song), edge: 512 }));
    }

    #[test]
    fn sound_route_404s_until_decoded_then_serves_ranges_with_cors() {
        let dir = tempfile::tempdir().unwrap();
        let movie = dir.path().join("movie.mkv");
        std::fs::write(&movie, b"matroska").unwrap();
        let state = state_with(dir.path());
        let sound = |path: &Path, stream: u32, range: Option<&str>| {
            let mut req = get("sound", path, range);
            *req.uri_mut() = format!("{}?s={stream}", req.uri()).parse().unwrap();
            req.headers_mut().insert("Origin", "http://tauri.localhost".parse().unwrap());
            handle(&req, &state)
        };
        assert_eq!(sound(&movie, 1, None).status(), 404);
        let target = state.sounds.target_for(&movie, 1, "webm").unwrap();
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, vec![5u8; 1000]).unwrap();
        let full = sound(&movie, 1, None);
        assert_eq!(full.status(), 200);
        assert_eq!(full.body().len(), 1000);
        assert_eq!(full.headers()["Content-Type"], "video/webm");
        assert_eq!(full.headers()["Access-Control-Allow-Origin"], "http://tauri.localhost");
        let part = sound(&movie, 1, Some("bytes=100-199"));
        assert_eq!(part.status(), 206);
        assert_eq!(part.headers()["Content-Range"], "bytes 100-199/1000");
        assert_eq!(part.headers()["Access-Control-Allow-Origin"], "http://tauri.localhost");
        // Another track of the same file is not there yet; files outside the folder are refused.
        assert_eq!(sound(&movie, 2, None).status(), 404);
        assert_eq!(sound(&dir.path().join("missing.mkv"), 1, None).status(), 404);
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(sound(&outside.path().join("x.mkv"), 1, None).status(), 403);
    }

    #[test]
    fn sound_route_serves_a_lossless_track_as_a_wav_in_parts() {
        use crate::sound_cache::tests::{streaming, TRACK};
        use crate::sound_stream::tests::{track, STEREO};
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_with(dir.path());
        let (cache, _decoder, movie) = streaming(dir.path(), std::time::Duration::ZERO);
        state.sounds = Arc::new(cache);
        let wav = |path: &Path, stream: u32, range: Option<&str>| {
            let mut req = get("sound", path, range);
            *req.uri_mut() = format!("{}?s={stream}&v=7&w=1", req.uri()).parse().unwrap();
            req.headers_mut().insert("Origin", "http://tauri.localhost".parse().unwrap());
            handle(&req, &state)
        };
        state.sounds.prepare(&movie, 5, &|_| {}).unwrap();
        // The WAV's whole length is known from the first answer on: 68 bytes of header, then PCM.
        let total = 68 + TRACK * 4;
        let head = wav(&movie, 5, Some("bytes=0-99"));
        assert_eq!(head.status(), 206);
        assert_eq!(head.headers()["Content-Type"], "audio/wav");
        assert_eq!(head.headers()["Accept-Ranges"], "bytes");
        assert_eq!(head.headers()["Content-Range"], format!("bytes 0-99/{total}"));
        assert_eq!(head.headers()["Access-Control-Allow-Origin"], "http://tauri.localhost");
        assert_eq!((&head.body()[..4], &head.body()[8..12], head.body().len()), (&b"RIFF"[..], &b"WAVE"[..], 100));
        assert!(head.body()[68..] == track(&STEREO, 0, 8));
        // A seek is one open-ended request from the byte of that moment: answered with a part.
        let at = 68 + 4 * 3_000_000u64;
        let seek = wav(&movie, 5, Some(&format!("bytes={at}-")));
        assert_eq!(seek.status(), 206);
        let n = seek.body().len() as u64;
        assert!((4..=MAX_CHUNK).contains(&n));
        assert_eq!(seek.headers()["Content-Range"], format!("bytes {at}-{}/{total}", at + n - 1));
        assert!(seek.body()[..n as usize / 4 * 4] == track(&STEREO, 3_000_000, 3_000_000 + n / 4));
        // Without a range the answer is still a part, from the start.
        let whole = wav(&movie, 5, None);
        assert_eq!(whole.status(), 206);
        assert!(whole.headers()["Content-Range"].to_str().unwrap().starts_with("bytes 0-"));
        // Past the end.
        let past = wav(&movie, 5, Some(&format!("bytes={total}-")));
        assert_eq!((past.status(), &past.headers()["Content-Range"]), (http::StatusCode::RANGE_NOT_SATISFIABLE, &format!("bytes */{total}").parse().unwrap()));
        // A lossy track is never played this way; missing files and files outside the folder as ever.
        assert_eq!(wav(&movie, 2, None).status(), 404);
        assert_eq!(wav(&dir.path().join("missing.mkv"), 5, None).status(), 404);
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(wav(&outside.path().join("x.mkv"), 5, None).status(), 403);
        state.sounds.cancel(&movie);
    }

    #[test]
    fn handle_forbids_outside_paths_and_404s_missing() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("x.jpg");
        std::fs::write(&outside, b"x").unwrap();
        let state = state_with(dir.path());
        assert_eq!(handle(&get("file", &outside, None), &state).status(), 403);
        assert_eq!(handle(&get("thumb", &outside, None), &state).status(), 403);
        assert_eq!(handle(&get("file", &dir.path().join("nope.jpg"), None), &state).status(), 404);
        assert_eq!(handle(&get("thumb", &dir.path().join("nope.jpg"), None), &state).status(), 404);
    }

    #[test]
    fn thumb_urls_may_ask_for_the_sharp_edge() {
        assert_eq!(thumb_edge(Some("v=1-2-r3&e=1024")), Some(1024));
        assert_eq!(thumb_edge(Some("v=1-2-r3")), None);
        assert_eq!(thumb_edge(Some("e=x")), None);
    }

    #[test]
    fn thumb_urls_name_the_file_version() {
        let r = crate::thumbs::RENDER_VERSION;
        assert_eq!(thumb_version(Some(&format!("v=1700-42-r{r}"))), Some((1700, 42)));
        assert_eq!(thumb_version(Some(&format!("x=1&v=-5-0-r{r}"))), Some((-5, 0)));
        assert_eq!(thumb_version(Some("v=1700")), None);
        assert_eq!(thumb_version(Some(&format!("v=1700-42-r{}", r + 1))), None);
        assert_eq!(thumb_version(None), None);
    }

    #[test]
    fn versioned_thumbs_are_cached_for_good_and_misses_never() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9])).save(&photo).unwrap();
        let state = state_with(dir.path());
        let enc = utf8_percent_encode(&photo.to_string_lossy(), JS_COMPONENT).to_string();
        let md = std::fs::metadata(&photo).unwrap();
        let m = crate::scan::modified_ms(&md);
        let url = format!("http://media.localhost/thumb/{enc}?v={m}-{}-r{}", md.len(), crate::thumbs::RENDER_VERSION);
        let req = || http::Request::builder().uri(url.as_str()).body(Vec::new()).unwrap();
        let miss = handle(&req(), &state);
        assert_eq!(miss.status(), 404);
        assert_eq!(miss.headers().get("Cache-Control").unwrap(), "no-store");
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let q = crate::thumbs::ThumbQueue::new(state.thumbs.clone(), 1, move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        q.enqueue("", vec![photo.clone()], crate::thumbs::Priority::Requested);
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        let hit = handle(&req(), &state);
        assert_eq!(hit.status(), 200);
        assert_eq!(hit.headers().get("Cache-Control").unwrap(), "max-age=31536000, immutable");
        // The plain URL still works, without the long-lived caching.
        let plain_hit = handle(&get("thumb", &photo, None), &state);
        assert_eq!(plain_hit.status(), 200);
        assert!(plain_hit.headers().get("Cache-Control").is_none());
    }
}

#[cfg(test)]
mod preview_timing {
    /// `LUMEN_FILE=<image> cargo test --release --lib preview_timing -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn time_preview_steps() {
        let path = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let img = crate::decode::decode_for_display(&path, 2560).unwrap();
            let d = t.elapsed();
            let t = std::time::Instant::now();
            let bytes = crate::decode::encode_jpeg(&img, 90, [0, 0, 0]);
            println!("decode+resize {d:?}  encode {:?}  {}x{} {} KB", t.elapsed(), img.width(), img.height(), bytes.len() / 1024);
        }
    }
}
