//! Saving an edited video: trim, crop/rotate/straighten/borders and light & colour (the same
//! recipe as images, applied to every frame), mute, speed, a smaller size and a file-size limit.
//! Reads with Windows Media Foundation and writes H.264/AAC MP4 (or, for a lossless cut, copies
//! the compressed samples: see [`crate::video_cut`]). The source is only read. No Tauri dependency.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use windows::core::{Error as WinError, Interface, GUID, HSTRING};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use crate::edit::recipe::Recipe;
use crate::edit::render::render;
use crate::error::MediaError;
use crate::transcode::{even, find_streams, in_memory, new_type, pack, unpack, MfSession, TranscodeError, ALL_STREAMS, ENDOFSTREAM, MEDIA_SOURCE, STREAMTICK};

pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 4.0;
/// Media Foundation counts time in 100 ns units.
pub(crate) const HNS_PER_SECOND: f64 = 10_000_000.0;
/// The shortest clip that can be saved.
const MIN_LENGTH_S: f64 = 0.1;
/// The largest sound volume change, in dB either way.
pub const MAX_VOLUME_DB: f64 = 24.0;
/// The longest sound fade, in seconds.
pub const MAX_FADE_S: f64 = 10.0;
/// Frames decoded ahead of the one the recipe is applied to.
const PIPELINE_DEPTH: usize = 2;
/// A gap between kept parts longer than this is skipped by seeking instead of decoding through it.
pub(crate) const SEEK_GAP_S: f64 = 2.0;
/// A sped-up video keeps at most this many frames per second (or the source's rate when that is
/// higher than 30); the frames in between are dropped instead of encoded.
const MAX_FAST_FPS: f64 = 60.0;
const MIN_FAST_FPS: f64 = 30.0;
/// Bits per pixel per frame: visually clean H.264.
const BITS_PER_PIXEL: f64 = 0.12;
/// A re-encode never gets more than this much above the source's own bits per pixel.
const SOURCE_HEADROOM: f64 = 1.1;
const MIN_VIDEO_BITRATE: u32 = 1_000_000;
const MAX_VIDEO_BITRATE: u32 = 40_000_000;
/// Below this a size limit can't be met with a watchable picture.
pub const MIN_LIMIT_BITRATE: u32 = 150_000;
/// The size limit keeps this share for the container's own bytes.
const LIMIT_SHARE: f64 = 0.97;
/// AAC bytes per second: 192 kbit/s normally, 128 kbit/s under a size limit (the encoder takes
/// 12 000, 16 000, 20 000 or 24 000).
pub(crate) const AAC_BYTES: u32 = 24_000;
const AAC_BYTES_LIMITED: u32 = 16_000;
pub const MIN_EDGE: u32 = 64;
pub const MAX_EDGE: u32 = 16_384;
pub const MIN_TARGET_BYTES: u64 = 100_000;

/// What to do to a video. Times are seconds from the video's first frame.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoEdit {
    /// Applied to every frame (in the frame's displayed orientation).
    #[serde(default)]
    pub recipe: Recipe,
    /// Where the saved video starts.
    #[serde(default)]
    pub start: f64,
    /// Where it ends; `None` is the end of the source.
    #[serde(default)]
    pub end: Option<f64>,
    /// Leave the sound out.
    #[serde(default)]
    pub mute: bool,
    /// Playback speed of the saved video (1 = unchanged). Sound follows, so its pitch changes.
    #[serde(default = "one")]
    pub speed: f64,
    /// The longer side of the saved picture at most this many pixels (never enlarged).
    #[serde(default)]
    pub max_edge: Option<u32>,
    /// The saved file at most about this many bytes (the bit rate is chosen to fit).
    #[serde(default)]
    pub target_bytes: Option<u64>,
    /// Copy the compressed video instead of re-encoding it: the start moves to the key frame at
    /// or before it, and only rotation can change. See [`crate::video_cut`].
    #[serde(default)]
    pub lossless: bool,
    /// Several kept parts, in order (what lies between them is cut out). Empty: the one part from
    /// `start` to `end`. When set, there are at least two and `start`/`end` are ignored.
    #[serde(default)]
    pub segments: Vec<Span>,
    /// Sound volume change in dB (±24).
    #[serde(default)]
    pub volume_db: f64,
    /// Seconds of the saved video over which the sound fades in from silence / out to it.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// Save an animated GIF (no sound) instead of an MP4.
    #[serde(default)]
    pub gif: Option<crate::video_gif::GifOptions>,
    /// At a speed other than 1 the sound keeps its pitch (time-stretched) instead of following it.
    #[serde(default)]
    pub keep_pitch: bool,
}

/// A kept part of the source, in seconds from its first frame.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}

fn one() -> f64 {
    1.0
}

impl Default for VideoEdit {
    fn default() -> Self {
        VideoEdit { recipe: Recipe::default(), start: 0.0, end: None, mute: false, speed: 1.0, max_edge: None, target_bytes: None, lossless: false, segments: Vec::new(), volume_db: 0.0, fade_in: 0.0, fade_out: 0.0, gif: None, keep_pitch: false }
    }
}

impl VideoEdit {
    pub fn validate(&self) -> Result<(), MediaError> {
        let bad = |what: &str| Err(MediaError::Unsupported(format!("video edit: {what}")));
        self.recipe.validate()?;
        if !self.start.is_finite() || self.start < 0.0 {
            return bad("the start time is not valid");
        }
        if !(self.speed.is_finite() && (MIN_SPEED..=MAX_SPEED).contains(&self.speed)) {
            return bad("the speed must be between 0.25 and 4");
        }
        if self.max_edge.is_some_and(|e| !(MIN_EDGE..=MAX_EDGE).contains(&e)) {
            return bad("the size is not valid");
        }
        if self.target_bytes.is_some_and(|b| b < MIN_TARGET_BYTES) {
            return bad("the size limit is too small");
        }
        if !(self.volume_db.is_finite() && self.volume_db.abs() <= MAX_VOLUME_DB) {
            return bad("the volume must be between -24 and +24 dB");
        }
        if ![self.fade_in, self.fade_out].iter().all(|f| f.is_finite() && (0.0..=MAX_FADE_S).contains(f)) {
            return bad("fades must be between 0 and 10 seconds");
        }
        if let Some(g) = &self.gif {
            g.validate()?;
        }
        if self.lossless && !self.can_be_lossless() {
            return bad("only trimming, rotating and sound changes can be saved without re-encoding the picture");
        }
        if !self.segments.is_empty() {
            if self.segments.len() < 2 {
                return bad("one part is sent as start and end");
            }
            let mut prev_end = 0.0;
            for s in &self.segments {
                if !(s.start.is_finite() && s.end.is_finite()) || s.start < prev_end || s.end - s.start < MIN_LENGTH_S {
                    return bad("the parts overlap or are too short");
                }
                prev_end = s.end;
            }
            return Ok(());
        }
        match self.end {
            Some(end) if !end.is_finite() || end - self.start < MIN_LENGTH_S => bad("the clip is too short"),
            _ => Ok(()),
        }
    }

    /// Nothing would change: saving would only re-encode.
    pub fn is_unchanged(&self) -> bool {
        self.recipe.is_unedited()
            && self.start == 0.0
            && self.end.is_none()
            && !self.mute
            && self.speed == 1.0
            && self.max_edge.is_none()
            && self.target_bytes.is_none()
            && self.segments.is_empty()
            && !self.shapes_sound()
            && self.gif.is_none()
    }

    /// The sound's volume or fades change: it is decoded and encoded again.
    pub fn shapes_sound(&self) -> bool {
        self.volume_db != 0.0 || self.fade_in > 0.0 || self.fade_out > 0.0
    }

    /// The kept parts in seconds; the last one may run to the end of the source (`None`).
    pub fn parts(&self) -> Vec<(f64, Option<f64>)> {
        if self.segments.is_empty() {
            vec![(self.start, self.end)]
        } else {
            self.segments.iter().map(|s| (s.start, Some(s.end))).collect()
        }
    }

    /// Nothing is asked of the picture itself: the edit only trims (also several parts), rotates
    /// in steps of 90° or changes the sound, so the compressed video can be copied as it is.
    /// Sound whose volume changes is encoded again next to the copied picture.
    pub fn can_be_lossless(&self) -> bool {
        is_pure_rotation(&self.recipe)
            && self.speed == 1.0
            && self.max_edge.is_none()
            && self.target_bytes.is_none()
            && self.gif.is_none()
    }

    /// The picture is copied without a lossless save being asked for: nothing is asked of it, and
    /// the saved video starts at the first frame. (A copy can only start on a key frame, so a
    /// later start is only copied when the user chose that.) The result is what a re-encode would
    /// give, only faster and without loss.
    pub fn copies_picture_unasked(&self) -> bool {
        !self.lossless && self.can_be_lossless() && self.segments.is_empty() && self.start == 0.0
    }
}

/// The recipe only turns the picture in steps of 90° (or does nothing).
pub(crate) fn is_pure_rotation(r: &Recipe) -> bool {
    r.is_rotate_flip_only() && !r.flip_h && !r.flip_v
}

/// What happened besides the file being written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportReport {
    /// The video has sound, but Windows could not convert it, so the saved file is silent.
    pub sound_left_out: bool,
    /// The edit was to be copied without re-encoding, but a cut-out piece lay inside one group of
    /// pictures, so the video was re-encoded after all.
    pub reencoded: bool,
}

pub(crate) fn failed(what: impl Into<String>) -> TranscodeError {
    TranscodeError::Failed(MediaError::Unsupported(what.into()))
}

pub(crate) fn hns(seconds: f64) -> i64 {
    (seconds * HNS_PER_SECOND).round() as i64
}

/// A rectangle in a frame, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// An `MFVideoArea` blob (offsets as 16.16 fixed point, then the size) as a whole-pixel area.
pub(crate) fn parse_area(blob: &[u8]) -> Option<Area> {
    if blob.len() < 16 {
        return None;
    }
    let i16_at = |i: usize| i16::from_le_bytes([blob[i], blob[i + 1]]);
    let i32_at = |i: usize| i32::from_le_bytes([blob[i], blob[i + 1], blob[i + 2], blob[i + 3]]);
    // MFOffset { fract: u16, value: i16 }: the whole part is enough for pixel areas.
    let (x, y, w, h) = (i16_at(2), i16_at(6), i32_at(8), i32_at(12));
    if x < 0 || y < 0 || w <= 0 || h <= 0 {
        return None;
    }
    Some(Area { x: x as u32, y: y as u32, w: w as u32, h: h as u32 })
}

/// The part of a `w` x `h` frame that is shown: the display aperture when it lies inside the frame
/// and is smaller than it (e.g. 1920x1080 of a coded 1920x1088 H.264 frame), else the whole frame.
pub(crate) fn visible_area(w: u32, h: u32, aperture: Option<Area>) -> Area {
    match aperture {
        Some(a) if a.w > 1 && a.h > 1 && a.x + a.w <= w && a.y + a.h <= h && (a.w, a.h) != (w, h) => a,
        _ => Area { x: 0, y: 0, w, h },
    }
}

/// The width a `w` pixels wide picture with pixel aspect `par` (n:d) has in square pixels; `None`
/// when its pixels already are (about) square.
pub(crate) fn square_width(w: u32, par: (u32, u32)) -> Option<u32> {
    let (n, d) = par;
    if n == 0 || d == 0 || n == d {
        return None;
    }
    let sw = (w as f64 * n as f64 / d as f64).round() as u32;
    (sw.abs_diff(w) > 1).then(|| sw.clamp(2, MAX_EDGE))
}

/// `w` x `h` made to fit `max_edge` on its longer side (never enlarged), both sides even.
pub(crate) fn fit_edge(w: u32, h: u32, max_edge: Option<u32>) -> (u32, u32) {
    let long = w.max(h);
    match max_edge {
        Some(edge) if long > edge && edge > 0 => {
            let scale = edge as f64 / long as f64;
            let side = |v: u32| (((v as f64 * scale).round() as u32) & !1).max(2);
            (side(w), side(h))
        }
        _ => (w, h),
    }
}

/// Frame rate of the saved video: the source's rate times the speed, but a sped-up video keeps at
/// most the source's own rate (at least 30, at most 60) and drops the frames in between.
pub(crate) fn output_fps(fps: f64, speed: f64) -> f64 {
    let fps = if fps.is_finite() && fps > 0.0 { fps } else { 30.0 };
    if speed <= 1.0 {
        return (fps * speed).max(1.0);
    }
    (fps * speed).min(fps.clamp(MIN_FAST_FPS, MAX_FAST_FPS))
}

/// Picks which frames of a sped-up video are kept: one per output frame slot, so a 60 fps clip at
/// 4x keeps every fourth frame. Times are output times (after the speed change) in 100 ns.
#[derive(Debug, Clone)]
pub(crate) struct Slots {
    /// Length of one output frame.
    step: i64,
    /// Index of the last slot that got a frame.
    last: Option<i64>,
}

impl Slots {
    pub(crate) fn new(fps: f64) -> Slots {
        Slots { step: ((HNS_PER_SECOND / fps).round() as i64).max(1), last: None }
    }

    /// The time and length to write a frame shown at output time `t` with, or `None` when its
    /// slot already has a frame (it is dropped).
    pub(crate) fn take(&mut self, t: i64) -> Option<(i64, i64)> {
        // A little tolerance, so time stamps rounded just below a slot start do not skip it.
        let slot = (t.max(0) + self.step / 8).div_euclid(self.step);
        if self.last.is_some_and(|l| slot <= l) {
            return None;
        }
        self.last = Some(slot);
        Some((slot * self.step, self.step))
    }
}

/// The H.264 bit rate for a `w` x `h` picture at `fps`. `source_bpp` (the source's own bits per
/// pixel per frame) caps it, so a low-bit-rate source does not grow on saving.
pub(crate) fn edit_bitrate(w: u32, h: u32, fps: f64, source_bpp: Option<f64>) -> u32 {
    let fps = if fps.is_finite() && fps > 0.0 { fps.min(120.0) } else { 30.0 };
    let pixels = w as f64 * h as f64 * fps;
    let mut bpp = BITS_PER_PIXEL;
    if let Some(s) = source_bpp.filter(|s| s.is_finite() && *s > 0.0) {
        bpp = bpp.min(s * SOURCE_HEADROOM);
    }
    ((pixels * bpp) as u64).clamp(MIN_VIDEO_BITRATE as u64, MAX_VIDEO_BITRATE as u64) as u32
}

/// The video bit rate that makes `seconds` of video with `audio_bps` of sound fit in `bytes`.
pub(crate) fn limited_bitrate(bytes: u64, seconds: f64, audio_bps: u32) -> Result<u32, MediaError> {
    let seconds = seconds.max(MIN_LENGTH_S);
    let total = bytes as f64 * 8.0 * LIMIT_SHARE / seconds;
    let video = total - audio_bps as f64;
    if video < MIN_LIMIT_BITRATE as f64 {
        return Err(MediaError::Unsupported(
            "the video is too long for that size limit; choose a larger limit or a shorter part".to_string(),
        ));
    }
    Ok(video.min(MAX_VIDEO_BITRATE as f64) as u32)
}

/// The video bit rate of a re-encode: the rate for the picture and the source (see
/// [`edit_bitrate`]), lowered further when a size limit `target_bytes` needs less. A limit never
/// raises it, so the file is never bigger than it would be with no limit.
pub(crate) fn chosen_bitrate(
    target_bytes: Option<u64>,
    seconds: f64,
    audio_bps: u32,
    (w, h, fps): (u32, u32, f64),
    source_bpp: Option<f64>,
) -> Result<u32, MediaError> {
    let free = edit_bitrate(w, h, fps, source_bpp);
    match target_bytes {
        Some(bytes) => Ok(limited_bitrate(bytes, seconds, audio_bps)?.min(free)),
        None => Ok(free),
    }
}

/// The kept parts of the source in its own time stamps (100 ns), and where each one starts in the
/// saved video (before the speed change).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Parts {
    spans: Vec<(i64, Option<i64>)>,
    offsets: Vec<i64>,
}

/// The source's frames: one every `1 / fps` seconds from `t0` (100 ns).
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameGrid {
    pub t0: i64,
    pub fps: f64,
}

impl FrameGrid {
    /// A mark within this share of a frame after a frame's start counts as on it.
    const SLACK: f64 = 0.25;

    fn at(&self, k: f64) -> i64 {
        self.t0 + (k * HNS_PER_SECOND / self.fps).round() as i64
    }

    fn frames(&self, t: i64) -> f64 {
        (t - self.t0) as f64 * self.fps / HNS_PER_SECOND
    }

    fn usable(&self) -> bool {
        self.fps.is_finite() && self.fps > 0.0
    }

    /// A start mark moved to the start of the frame shown at it, so that frame is kept.
    pub(crate) fn start_of(&self, t: i64) -> i64 {
        if !self.usable() {
            return t;
        }
        self.at((self.frames(t) + Self::SLACK).floor().max(0.0))
    }

    /// An end mark moved to the end of the frame shown just before it (the last frame kept).
    pub(crate) fn end_of(&self, t: i64) -> i64 {
        if !self.usable() {
            return t;
        }
        self.at((self.frames(t) - Self::SLACK).ceil().max(0.0))
    }
}

/// Where a time stamp of the source falls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// Before part `i` (in the gap before it, or before the first).
    Before(usize),
    /// Inside a part, at this time of the saved video (before the speed change).
    In(i64),
    /// After the last part.
    After,
}

impl Parts {
    /// `spans` are sorted and do not overlap; only the last one may have no end.
    pub(crate) fn new(spans: Vec<(i64, Option<i64>)>) -> Parts {
        let mut offsets = Vec::with_capacity(spans.len());
        let mut at = 0;
        for (s, e) in &spans {
            offsets.push(at);
            at += e.map_or(0, |e| (e - s).max(0));
        }
        Parts { spans, offsets }
    }

    pub(crate) fn start(&self, i: usize) -> i64 {
        self.spans[i].0
    }

    pub(crate) fn offset(&self, i: usize) -> i64 {
        self.offsets[i]
    }

    pub(crate) fn len(&self) -> usize {
        self.spans.len()
    }

    /// Where `t` falls, counting a frame `slack` early (marks sit on frame boundaries).
    pub(crate) fn place(&self, t: i64, slack: i64) -> Place {
        let t = t + slack;
        for (i, (s, e)) in self.spans.iter().enumerate() {
            if t < *s {
                return Place::Before(i);
            }
            if e.is_none_or(|e| t < e) {
                return Place::In(self.offsets[i] + (t - slack - s).max(0));
            }
        }
        Place::After
    }

    /// Length of the saved video before the speed change; an open last part ends at `source_end`.
    pub(crate) fn total(&self, source_end: Option<i64>) -> Option<i64> {
        let (last_start, last_end) = *self.spans.last()?;
        let last = self.offsets[self.offsets.len() - 1];
        last_end.or(source_end).map(|e| last + (e - last_start).max(0))
    }
}

/// How a decoded frame becomes an output frame: the shown area of the frame, square pixels, turned
/// upright, then the recipe, then fitted to the size limit.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geometry {
    pub area: Area,
    /// The width after making the pixels square (anamorphic sources).
    pub square_w: Option<u32>,
    /// A clockwise turn still to apply (0 when the reader has turned the frames upright, as a
    /// reader with video processing does).
    pub rotation: u32,
    pub max_edge: Option<u32>,
}

impl Geometry {
    #[cfg(test)]
    pub(crate) fn plain(w: u32, h: u32) -> Geometry {
        Geometry { area: Area { x: 0, y: 0, w, h }, square_w: None, rotation: 0, max_edge: None }
    }
}

fn resize_exact(img: &RgbaImage, w: u32, h: u32) -> Result<RgbaImage, MediaError> {
    if img.dimensions() == (w, h) {
        return Ok(img.clone());
    }
    let src = fast_image_resize::images::ImageRef::new(img.width(), img.height(), img.as_raw(), PixelType::U8x4)
        .map_err(|e| MediaError::Decode(format!("resize: {e}")))?;
    let mut dst = Image::new(w, h, PixelType::U8x4);
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    Resizer::new().resize(&src, &mut dst, &opts).map_err(|e| MediaError::Decode(format!("resize: {e}")))?;
    RgbaImage::from_raw(w, h, dst.into_vec()).ok_or_else(|| MediaError::Decode("resize: bad dimensions".into()))
}

/// One decoded frame run through `g` and the recipe; the result has even sides (H.264 needs them).
pub(crate) fn process(frame: RgbaImage, g: &Geometry, recipe: &Recipe, threads: usize) -> Result<RgbaImage, MediaError> {
    let (fw, fh) = frame.dimensions();
    let a = g.area;
    let shown = if (a.x, a.y, a.w, a.h) == (0, 0, fw, fh) || a.x + a.w > fw || a.y + a.h > fh {
        frame
    } else {
        image::imageops::crop_imm(&frame, a.x, a.y, a.w, a.h).to_image()
    };
    let square = match g.square_w {
        Some(w) => resize_exact(&shown, w, shown.height())?,
        None => shown,
    };
    let upright = match g.rotation {
        90 => image::imageops::rotate90(&square),
        180 => image::imageops::rotate180(&square),
        270 => image::imageops::rotate270(&square),
        _ => square,
    };
    let out = if recipe.is_unedited() { upright } else { render(&upright, recipe, threads)? };
    let (w, h) = out.dimensions();
    if w < 2 || h < 2 {
        return Err(MediaError::Unsupported("the cropped video would be smaller than 2 pixels".into()));
    }
    let (fw, fh) = fit_edge(w, h, g.max_edge);
    if (fw, fh) != (w, h) {
        return resize_exact(&out, fw, fh);
    }
    let (ew, eh) = (w & !1, h & !1);
    if (ew, eh) == (w, h) {
        return Ok(out);
    }
    Ok(image::imageops::crop_imm(&out, 0, 0, ew, eh).to_image())
}

/// Saves `source` with `edit` applied as an MP4 at `target` (which must end in `.mp4` and not
/// exist). `progress` gets 0.0–1.0; `cancel` is checked between samples. On any error or cancel
/// `target` is removed.
pub fn export(
    source: &Path,
    target: &Path,
    edit: &VideoEdit,
    threads: usize,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<ExportReport, TranscodeError> {
    let result = (|| {
        edit.validate().map_err(TranscodeError::Failed)?;
        let _mf = MfSession::start()?;
        // Reader, writer and samples are dropped before `_mf` shuts Media Foundation down.
        if let Some(gif) = edit.gif {
            unsafe { crate::video_gif::export(source, target, edit, gif, threads, cancel, progress).map(|()| ExportReport::default()) }
        } else if edit.lossless || edit.copies_picture_unasked() {
            match unsafe { crate::video_cut::cut(source, target, edit, cancel, progress) } {
                // A cut-out piece inside one group of pictures: nothing was written, and the edit
                // is saved by re-encoding instead (exact, only slower), which the report says.
                Err(TranscodeError::Failed(MediaError::Unsupported(why))) if why == crate::video_cut::NEEDS_ENCODING => {
                    eprintln!("lumen: {why}; re-encoding instead of copying");
                    let encoded = VideoEdit { lossless: false, ..edit.clone() };
                    unsafe { run(source, target, &encoded, threads, cancel, progress) }.map(|r| ExportReport { reencoded: true, ..r })
                }
                // Not asked for: whatever the copy can't do (a container or codec an MP4 can't
                // take as it is, sound that can't be converted) is done by encoding everything.
                Err(TranscodeError::Failed(why)) if !edit.lossless => {
                    eprintln!("lumen: the picture of {} can't be copied ({why:?}); re-encoding", source.display());
                    remove_partial(target);
                    progress(0.0);
                    unsafe { run(source, target, edit, threads, cancel, progress) }
                }
                other => other,
            }
        } else {
            unsafe { run(source, target, edit, threads, cancel, progress) }
        }
    })();
    if result.is_err() {
        remove_partial(target);
    }
    result
}

pub(crate) fn remove_partial(target: &Path) {
    match std::fs::remove_file(target) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("lumen: could not remove partial {}: {e}", target.display()),
    }
}

/// Copies a decoded RGB32 sample into an image (alpha set opaque).
pub(crate) unsafe fn frame_of(sample: &IMFSample, w: u32, h: u32) -> Result<RgbaImage, WinError> {
    let buffer = sample.ConvertToContiguousBuffer()?;
    let two_d: IMF2DBuffer = buffer.cast()?;
    let (mut scan0, mut pitch) = (std::ptr::null_mut::<u8>(), 0i32);
    two_d.Lock2D(&mut scan0, &mut pitch)?;
    let mut out = vec![0u8; w as usize * h as usize * 4];
    let row_len = w as usize * 4;
    for y in 0..h as usize {
        // `pitch` is negative for bottom-up frames; `scan0` always is the top row.
        let row = std::slice::from_raw_parts(scan0.offset(y as isize * pitch as isize), row_len);
        bgra_to_rgba(row, &mut out[y * row_len..(y + 1) * row_len]);
    }
    two_d.Unlock2D()?;
    RgbaImage::from_raw(w, h, out).ok_or_else(|| WinError::from_hresult(E_POINTER))
}

/// Swaps blue and red and sets alpha opaque. Works on 16-byte blocks so it vectorises.
pub(crate) fn bgra_to_rgba(src: &[u8], dst: &mut [u8]) {
    let mut s = src.chunks_exact(16);
    let mut d = dst.chunks_exact_mut(16);
    for (d, s) in (&mut d).zip(&mut s) {
        for i in (0..16).step_by(4) {
            d[i] = s[i + 2];
            d[i + 1] = s[i + 1];
            d[i + 2] = s[i];
            d[i + 3] = 255;
        }
    }
    for (d, s) in d.into_remainder().chunks_exact_mut(4).zip(s.remainder().chunks_exact(4)) {
        d.copy_from_slice(&[s[2], s[1], s[0], 255]);
    }
}

/// A top-down RGB32 sample holding `img`.
unsafe fn sample_of(img: &RgbaImage, time: i64, duration: i64) -> Result<IMFSample, WinError> {
    let len = img.as_raw().len() as u32;
    let buffer = MFCreateMemoryBuffer(len)?;
    let mut data = std::ptr::null_mut::<u8>();
    buffer.Lock(&mut data, None, None)?;
    // The same swap turns RGBA back into BGRA.
    bgra_to_rgba(img.as_raw(), std::slice::from_raw_parts_mut(data, len as usize));
    buffer.Unlock()?;
    buffer.SetCurrentLength(len)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buffer)?;
    sample.SetSampleTime(time)?;
    sample.SetSampleDuration(duration)?;
    Ok(sample)
}

/// A source reader for `source`; `processing` turns on the reader's colour conversion, scaling and
/// deinterlacing. Hardware transforms stay off (see transcode.rs: they hang or crash without a
/// Direct3D device manager).
pub(crate) unsafe fn open_reader(source: &Path, processing: bool) -> Result<IMFSourceReader, WinError> {
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.ok_or_else(|| WinError::from_hresult(E_POINTER))?;
    if processing {
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
    }
    MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), &attrs)
}

/// Length of the source in 100 ns, when it says.
pub(crate) unsafe fn duration_of(reader: &IMFSourceReader) -> Option<i64> {
    reader
        .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION)
        .ok()
        .and_then(|pv| u64::try_from(&pv).ok())
        .map(|d| d as i64)
        .filter(|d| *d > 0)
}

/// Where the video's own timeline starts, and how long its frames really are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Timeline {
    /// Time of the first frame shown, which the editor's timeline (and the preview's) calls 0.
    /// Camcorder MTS files often start later than 0, and an MP4's edit list can hide its first
    /// frames.
    pub t0: i64,
    /// The shortest frame length seen, when the samples carry plausible lengths.
    pub frame: Option<i64>,
}

impl Timeline {
    /// Folds in the first compressed samples (decode order): `(time, length)`, where a sample
    /// without a time stamp of its own (MPEG-TS only stamps some) has `None`.
    pub(crate) fn from_samples(samples: &[(Option<i64>, Option<i64>)]) -> Timeline {
        let t0 = samples.iter().filter_map(|(t, _)| *t).min().unwrap_or(0).max(0);
        // Lengths under 1 ms (MPEG-TS gives 1) or over 1 s are not frame lengths.
        let frame = samples.iter().filter_map(|(_, d)| *d).filter(|d| (10_000..=10_000_000).contains(d)).min();
        Timeline { t0, frame }
    }

    /// The frame rate to work with: the stream's declared one, unless the frames are clearly
    /// shorter or longer than it says (some MKV files declare half their real rate).
    pub(crate) fn fps(&self, declared: f64) -> f64 {
        match self.frame {
            Some(f) => {
                let measured = HNS_PER_SECOND / f as f64;
                if declared > 0.0 && ((measured - declared) / measured).abs() < 0.2 {
                    declared
                } else {
                    measured
                }
            }
            None => declared,
        }
    }
}

/// The timelines read last, by path, with the file's size and change time: the editor asks for the
/// same video's again and again (every key frame looked up, every frame grabbed, the save).
static TIMELINES: std::sync::Mutex<Vec<(std::path::PathBuf, (u64, Option<std::time::SystemTime>), Timeline)>> = std::sync::Mutex::new(Vec::new());
const TIMELINES_KEPT: usize = 8;

/// The [`Timeline`] of `source`, from its first few compressed video samples (no decoding). Kept
/// for the files asked about last, until the file changes.
pub(crate) unsafe fn timeline(source: &Path) -> Timeline {
    let stamp = std::fs::metadata(source).ok().map(|m| (m.len(), m.modified().ok()));
    if let Some(stamp) = stamp {
        let kept = TIMELINES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, t)) = kept.iter().find(|(p, s, _)| p == source && *s == stamp) {
            return *t;
        }
    }
    match read_timeline(source) {
        Ok(t) => {
            if let Some(stamp) = stamp {
                let mut kept = TIMELINES.lock().unwrap_or_else(|e| e.into_inner());
                kept.retain(|(p, _, _)| p != source);
                if kept.len() >= TIMELINES_KEPT {
                    kept.remove(0);
                }
                kept.push((source.to_path_buf(), stamp, t));
            }
            t
        }
        Err(e) => {
            eprintln!("lumen: could not read the first video times of {}, using 0: {e}", source.display());
            Timeline::default()
        }
    }
}

unsafe fn read_timeline(source: &Path) -> Result<Timeline, WinError> {
    let reader = open_reader(source, false)?;
    let (video, _) = find_streams(&reader);
    let Some(video) = video else { return Ok(Timeline::default()) };
    reader.SetStreamSelection(ALL_STREAMS, false)?;
    reader.SetStreamSelection(video, true)?;
    // B-frames come after their key frame, so a few are read.
    let mut samples = Vec::new();
    for _ in 0..12 {
        let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
        reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
        if let Some(s) = sample {
            samples.push((s.GetSampleTime().ok(), s.GetSampleDuration().ok()));
        }
        if flags & ENDOFSTREAM != 0 {
            break;
        }
    }
    let mut line = Timeline::from_samples(&samples);
    // An MP4 can say that it is shown from later than its first frame (a clip cut without
    // re-encoding starts at a key frame and hides what comes before the cut). The preview follows
    // that; Windows' reader does not, so the editor's 0 is moved to where the preview starts.
    if crate::video_cut::is_mp4_family(source) {
        if let Some(start) = crate::mp4_edits::start_of(source) {
            line.t0 = line.t0.max(start);
        }
    }
    Ok(line)
}

/// The source video stream's own properties.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SourceVideo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub rotation: u32,
    pub par: (u32, u32),
    pub bitrate: Option<u32>,
}

impl SourceVideo {
    pub(crate) unsafe fn of(native: &IMFMediaType) -> Result<SourceVideo, WinError> {
        let (width, height) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let (num, den) = native.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((30, 1));
        let fps = if num == 0 || den == 0 { 30.0 } else { num as f64 / den as f64 };
        Ok(SourceVideo {
            width,
            height,
            fps,
            rotation: native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360,
            par: native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).map(unpack).unwrap_or((1, 1)),
            bitrate: native.GetUINT32(&MF_MT_AVG_BITRATE).ok().filter(|b| *b > 0),
        })
    }

    /// Width, height and pixel aspect of the picture turned upright by the file's rotation. A
    /// reader with video processing on hands out frames turned this way (it applies the rotation;
    /// asked for the unturned size, it would shrink the turned picture into it with bars).
    pub(crate) fn upright(&self) -> (u32, u32, (u32, u32)) {
        if matches!(self.rotation, 90 | 270) {
            (self.height, self.width, (self.par.1, self.par.0))
        } else {
            (self.width, self.height, self.par)
        }
    }

    /// Bits per pixel per frame of the source, when its bit rate is known.
    fn bpp(&self) -> Option<f64> {
        let px = self.width as f64 * self.height as f64 * self.fps;
        self.bitrate.filter(|_| px > 0.0).map(|b| b as f64 / px)
    }
}

/// The decoded frame size, pixel aspect and [`Geometry`] of a video stream whose output type is set
/// (by a reader with video processing on, which has already turned the frames upright).
pub(crate) unsafe fn decoded_geometry(decoded: &IMFMediaType, src: &SourceVideo, max_edge: Option<u32>) -> Result<(u32, u32, (u32, u32), Geometry), WinError> {
    let (dw, dh) = unpack(decoded.GetUINT64(&MF_MT_FRAME_SIZE)?);
    let par = decoded.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).map(unpack).unwrap_or(src.upright().2);
    let area = visible_area(dw, dh, aperture_of(decoded));
    Ok((dw, dh, par, Geometry { area, square_w: square_width(area.w, par), rotation: 0, max_edge }))
}

/// Whether a frame stamped `time` lasting `length` is the one shown at `target` (or the first one
/// after it, when the reader landed late). All in 100 ns.
pub(crate) fn shows(time: i64, length: i64, target: i64) -> bool {
    time + length.max(1) > target
}

/// The frame of `source` shown `seconds` after its first frame, at full size, with `recipe` applied
/// (what the editor's "Save frame" writes). Decodes forward from the key frame before it.
pub fn grab_frame(source: &Path, seconds: f64, recipe: &Recipe, threads: usize) -> Result<RgbaImage, MediaError> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(MediaError::Unsupported("the time is not valid".into()));
    }
    recipe.validate()?;
    let mf_error = |e: WinError| MediaError::Unsupported(format!("Windows can't read this video: {}", crate::transcode::mf_text(&e)));
    let _mf = MfSession::start().map_err(mf_error)?;
    unsafe {
        let t0 = timeline(source).t0;
        let target = t0 + hns(seconds);
        let reader = open_reader(source, true).map_err(mf_error)?;
        let (video, _) = find_streams(&reader);
        let video = video.ok_or_else(|| MediaError::Unsupported("the file has no video Windows can read".into()))?;
        reader.SetStreamSelection(ALL_STREAMS, false).map_err(mf_error)?;
        reader.SetStreamSelection(video, true).map_err(mf_error)?;
        let native = reader.GetNativeMediaType(video, 0).map_err(mf_error)?;
        let src = SourceVideo::of(&native).map_err(mf_error)?;
        // Seek first: some decoders (HEVC) refuse a seek once the output type is set.
        if target > t0 {
            if let Err(e) = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(target)) {
                eprintln!("lumen: seek failed, reading forward: {e}");
            }
        }
        let want = new_type(&MFMediaType_Video, &MFVideoFormat_RGB32).map_err(mf_error)?;
        let (uw, uh, _) = src.upright();
        want.SetUINT64(&MF_MT_FRAME_SIZE, pack(uw, uh)).map_err(mf_error)?;
        // An HDR video's frame is tone-mapped to SDR before the recipe is applied.
        let hdr = crate::video_info::set_rgb_output(&reader, video, &native, &want).map_err(mf_error)?;
        let decoded = reader.GetCurrentMediaType(video).map_err(mf_error)?;
        let (dw, dh, _, geometry) = decoded_geometry(&decoded, &src, None).map_err(mf_error)?;
        let mut last: Option<IMFSample> = None;
        loop {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)).map_err(mf_error)?;
            if let Some(sample) = sample {
                let length = sample.GetSampleDuration().unwrap_or(0);
                if shows(time, length, target) {
                    last = Some(sample);
                    break;
                }
                last = Some(sample);
            }
            if flags & ENDOFSTREAM != 0 {
                break; // past the last frame: the last one is shown
            }
        }
        let sample = last.ok_or_else(|| MediaError::Unsupported("there is no frame at that time".into()))?;
        let frame = crate::video_info::frame_of(&sample, dw, dh, hdr).map_err(mf_error)?;
        process(frame, &geometry, recipe, threads)
    }
}

unsafe fn aperture_of(t: &IMFMediaType) -> Option<Area> {
    let mut blob = [0u8; 16];
    let mut size = 0u32;
    t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, Some(&mut size)).ok()?;
    parse_area(&blob[..(size as usize).min(16)])
}

/// The sound's volume over the saved video: a gain, and half-cosine fades from and to silence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SoundShape {
    pub gain: f32,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Length of the saved video in seconds (where the fade out ends).
    pub total: f64,
}

impl SoundShape {
    pub(crate) fn of(edit: &VideoEdit, total: f64) -> SoundShape {
        SoundShape { gain: 10f64.powf(edit.volume_db / 20.0) as f32, fade_in: edit.fade_in, fade_out: edit.fade_out, total }
    }

    /// The factor at `t` seconds into the saved video.
    pub(crate) fn at(&self, t: f64) -> f32 {
        let curve = |x: f64| (0.5 - 0.5 * (std::f64::consts::PI * x.clamp(0.0, 1.0)).cos()) as f32;
        let mut g = self.gain;
        if self.fade_in > 0.0 && t < self.fade_in {
            g *= curve(t / self.fade_in);
        }
        let left = self.total - t;
        if self.fade_out > 0.0 && left < self.fade_out {
            g *= curve(left / self.fade_out);
        }
        g
    }
}

/// Interleaved integer PCM (16, 24 or 32 bits) as Media Foundation hands it out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pcm {
    pub bits: u32,
    pub channels: u32,
    /// Frames per second of the saved video (the rate the PCM is declared at).
    pub rate: f64,
}

/// Scales the PCM frames in `data`, the first of which plays `start` seconds into the saved video,
/// by `shape` (clipping at full scale).
pub(crate) fn shape_pcm(data: &mut [u8], pcm: Pcm, start: f64, shape: &SoundShape) {
    let width = (pcm.bits / 8) as usize;
    let frame = width * pcm.channels.max(1) as usize;
    if !matches!(width, 2..=4) || frame == 0 {
        return;
    }
    for (k, f) in data.chunks_exact_mut(frame).enumerate() {
        let g = shape.at(start + k as f64 / pcm.rate);
        if g == 1.0 {
            continue;
        }
        for v in f.chunks_exact_mut(width) {
            match width {
                2 => {
                    let x = i16::from_le_bytes([v[0], v[1]]) as f32 * g;
                    v.copy_from_slice(&(x.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16).to_le_bytes());
                }
                3 => {
                    let x = (i32::from_le_bytes([0, v[0], v[1], v[2]]) >> 8) as f32 * g;
                    let y = x.round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                    v.copy_from_slice(&y.to_le_bytes()[..3]);
                }
                _ => {
                    let x = i32::from_le_bytes([v[0], v[1], v[2], v[3]]) as f64 * g as f64;
                    v.copy_from_slice(&(x.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32).to_le_bytes());
                }
            }
        }
    }
}

/// Interleaved integer PCM as floats in -1..1.
pub(crate) fn pcm_to_f32(data: &[u8], bits: u32) -> Vec<f32> {
    match bits {
        16 => data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0).collect(),
        24 => data.chunks_exact(3).map(|b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0).collect(),
        32 => data.chunks_exact(4).map(|b| (i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64 / 2_147_483_648.0) as f32).collect(),
        _ => Vec::new(),
    }
}

/// Floats in -1..1 as interleaved integer PCM (clipped at full scale).
pub(crate) fn f32_to_pcm(samples: &[f32], bits: u32) -> Vec<u8> {
    match bits {
        16 => samples.iter().flat_map(|v| ((v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16).to_le_bytes()).collect(),
        24 => samples
            .iter()
            .flat_map(|v| {
                let x = (v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                let b = x.to_le_bytes();
                [b[0], b[1], b[2]]
            })
            .collect(),
        32 => samples.iter().flat_map(|v| (((*v as f64) * 2_147_483_648.0).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32).to_le_bytes()).collect(),
        _ => Vec::new(),
    }
}

/// The sound time-stretched to the speed (pitch kept), written as new samples on the saved
/// timeline from the first one's time on.
struct Stretched {
    stretcher: crate::video_stretch::Stretcher,
    pcm: Pcm,
    shape: Option<SoundShape>,
    /// Saved time of the first sample (100 ns), once there is one, and the frames written since.
    base: Option<i64>,
    written: u64,
}

impl Stretched {
    unsafe fn push(&mut self, sample: &IMFSample, time: i64, writer: &IMFSinkWriter, sink: u32) -> Result<(), WinError> {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let input = pcm_to_f32(std::slice::from_raw_parts(data, len as usize), self.pcm.bits);
        buffer.Unlock()?;
        self.base.get_or_insert(time);
        let out = self.stretcher.push(&input);
        self.write(out, writer, sink)
    }

    unsafe fn finish(&mut self, writer: &IMFSinkWriter, sink: u32) -> Result<(), WinError> {
        if self.base.is_none() {
            return Ok(());
        }
        let out = self.stretcher.finish();
        self.write(out, writer, sink)
    }

    unsafe fn write(&mut self, mut out: Vec<f32>, writer: &IMFSinkWriter, sink: u32) -> Result<(), WinError> {
        let channels = self.pcm.channels.max(1) as usize;
        let frames = out.len() / channels;
        if frames == 0 {
            return Ok(());
        }
        let base = self.base.unwrap_or(0);
        let at = |n: u64| base + (n as f64 * HNS_PER_SECOND / self.pcm.rate) as i64;
        if let Some(shape) = &self.shape {
            for (k, f) in out.chunks_exact_mut(channels).enumerate() {
                let g = shape.at(at(self.written + k as u64) as f64 / HNS_PER_SECOND);
                f.iter_mut().for_each(|v| *v *= g);
            }
        }
        let bytes = f32_to_pcm(&out, self.pcm.bits);
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut data = std::ptr::null_mut::<u8>();
        buffer.Lock(&mut data, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&buffer)?;
        let (t, end) = (at(self.written), at(self.written + frames as u64));
        s.SetSampleTime(t)?;
        s.SetSampleDuration(end - t)?;
        writer.WriteSample(sink, &s)?;
        self.written += frames as u64;
        Ok(())
    }
}

/// Applies `shape` to a decoded PCM sample in place.
pub(crate) unsafe fn shape_sample(sample: &IMFSample, pcm: Pcm, start: f64, shape: &SoundShape) -> Result<(), WinError> {
    let buffer = sample.ConvertToContiguousBuffer()?;
    let (mut data, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
    buffer.Lock(&mut data, None, Some(&mut len))?;
    shape_pcm(std::slice::from_raw_parts_mut(data, len as usize), pcm, start, shape);
    buffer.Unlock()
}

/// The sound plan: copied as it is (AAC at normal speed) or encoded as AAC at `bytes` per second.
#[derive(Clone, Copy)]
enum SoundPlan {
    Copy,
    Encode(u32),
}

/// One sound track of a re-encode.
struct Track {
    stream: u32,
    sink: u32,
    /// Set when the track is decoded and its volume changes.
    shaping: Option<Pcm>,
    /// Set when the track keeps its pitch at another speed.
    stretched: Option<Stretched>,
    /// Where its sound written so far ends, on the saved video's time.
    end: i64,
    open: bool,
}

unsafe fn run(
    source: &Path,
    target: &Path,
    edit: &VideoEdit,
    threads: usize,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<ExportReport, TranscodeError> {
    let timeline = timeline(source);
    let t0 = timeline.t0;
    let reader = open_reader(source, true)?;
    let (video, audio) = find_streams(&reader);
    let Some(video) = video else { return Err(failed("the file has no video Windows can read")) };
    let audio = audio.filter(|_| !edit.mute);
    // Every sound track is kept (a second language, a microphone on its own track), the first
    // one first. They are selected before the seek below, so that all start at the same place.
    let audios: Vec<u32> = match audio {
        Some(first) => {
            let mut all = crate::transcode::audio_streams(&reader);
            all.retain(|&a| a != first);
            all.insert(0, first);
            all
        }
        None => Vec::new(),
    };
    reader.SetStreamSelection(ALL_STREAMS, false)?;
    reader.SetStreamSelection(video, true)?;
    for &a in &audios {
        reader.SetStreamSelection(a, true)?;
    }

    let native = reader.GetNativeMediaType(video, 0)?;
    let src = SourceVideo::of(&native)?;
    let fps = timeline.fps(src.fps);
    let duration = duration_of(&reader);
    let grid = FrameGrid { t0, fps };
    let parts = Parts::new(edit.parts().into_iter().map(|(s, e)| (grid.start_of(t0 + hns(s)), e.map(|e| grid.end_of(t0 + hns(e))))).collect());
    let start = parts.start(0);
    if duration.is_some_and(|d| start - t0 >= d) {
        return Err(failed("the start is after the end of the video"));
    }
    // Seek before any output type is set: some decoders (HEVC) refuse a seek after that. It lands
    // on the key frame before `start`; the frames up to `start` are dropped below. A source that
    // can't seek is read forward instead.
    let mut can_seek = true;
    if start > t0 {
        if let Err(e) = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start)) {
            eprintln!("lumen: seek failed, reading forward: {e}");
            can_seek = false;
        }
    }

    // Frames are worked on as pixels only when something has to change in them. A turn of the
    // recipe in steps of 90° is written as the MP4's display rotation instead. The reader turns the
    // frames upright by the file's own rotation, so that one is not written again.
    // An HDR video is always worked on as pixels: the saved H.264 is SDR, so every frame is
    // tone-mapped, as Save frame and the previews do (left to itself the video processor makes PQ
    // too bright with clipped highlights and HLG far too dark).
    let pixels = !is_pure_rotation(&edit.recipe) || crate::video_info::hdr_of(&native).is_some();
    let out_rotation = if pixels { 0 } else { edit.recipe.rotate as u32 % 360 };
    let (uw, uh, upar) = src.upright();
    let want = if pixels {
        let t = new_type(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
        // Pinned to the stream's (upright) size: otherwise the processor may offer the coded size
        // (1088 rows for 1080p H.264) and the extra rows end up in the picture.
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(uw, uh))?;
        t
    } else {
        // The video processor scales to the size limit; the pixel aspect stays the source's.
        let display_w = square_width(uw, upar).unwrap_or(uw);
        let (fw, _) = fit_edge(display_w, uh, edit.max_edge);
        let scale = fw as f64 / display_w.max(1) as f64;
        let (w, h) = if scale < 1.0 { (even((uw as f64 * scale) as u32), even((uh as f64 * scale) as u32)) } else { (even(uw), even(uh)) };
        let t = new_type(&MFMediaType_Video, &MFVideoFormat_NV12)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        t
    };
    let hdr = if pixels {
        crate::video_info::set_rgb_output(&reader, video, &native, &want)?
    } else {
        reader.SetCurrentMediaType(video, None, &want)?;
        None
    };
    let decoded = reader.GetCurrentMediaType(video)?;
    let (dw, dh, par, geometry) = decoded_geometry(&decoded, &src, edit.max_edge)?;

    // Output size: what the recipe makes of a frame of this size.
    let (ow, oh) = if pixels {
        process(RgbaImage::new(dw, dh), &geometry, &edit.recipe, threads).map_err(TranscodeError::Failed)?.dimensions()
    } else {
        (dw, dh)
    };
    let out_fps = output_fps(fps, edit.speed);
    // A sped-up video drops the frames that would come faster than `out_fps`.
    let mut slots = (fps * edit.speed > out_fps + 0.01).then(|| Slots::new(out_fps));
    let rate = pack((out_fps * 1000.0).round() as u32, 1000);

    let span = parts.total(duration.map(|d| d + t0)).unwrap_or(i64::MAX).max(1) as f64;
    let saved_seconds = span / HNS_PER_SECOND / edit.speed;
    let plan_of = |a: u32| {
        if edit.speed == 1.0 && edit.target_bytes.is_none() && !edit.shapes_sound() && crate::transcode::can_copy_audio(&reader, a) {
            SoundPlan::Copy
        } else {
            SoundPlan::Encode(if edit.target_bytes.is_some() { AAC_BYTES_LIMITED } else { AAC_BYTES })
        }
    };
    let plans: Vec<(u32, SoundPlan)> = audios.iter().map(|&a| (a, plan_of(a))).collect();
    // All the tracks together: a size limit counts every one of them.
    let audio_bps: u32 = plans
        .iter()
        .map(|&(a, plan)| match plan {
            SoundPlan::Copy => reader
                .GetNativeMediaType(a, 0)
                .and_then(|t| t.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND))
                .map(|b| b.saturating_mul(8))
                .unwrap_or(AAC_BYTES * 8),
            SoundPlan::Encode(b) => b * 8,
        })
        .fold(0u32, |n, b| n.saturating_add(b));
    // The source's bits per pixel are measured on the displayed picture.
    let bitrate = chosen_bitrate(edit.target_bytes, saved_seconds, audio_bps, (ow, oh, out_fps), src.bpp())
        .map_err(TranscodeError::Failed)?;

    let writer = MFCreateSinkWriterFromURL(&HSTRING::from(target.as_os_str()), None, None)?;
    hide(target);
    let video_out = new_type(&MFMediaType_Video, &MFVideoFormat_H264)?;
    video_out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
    video_out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    // High profile with CABAC (below): left to itself Windows' encoder writes Constrained
    // Baseline, which needs more bits for the same picture. Measured on 4K at 30 Mbit/s: SSIM
    // 20.0 dB to 21.0 dB for a fifth more time. Every player of the last fifteen years reads High.
    video_out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
    video_out.SetUINT64(&MF_MT_FRAME_SIZE, pack(ow, oh))?;
    video_out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
    // Pixels are square after the pixel path; the copy path keeps the source's pixel aspect.
    video_out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, if pixels { pack(1, 1) } else { pack(par.0.max(1), par.1.max(1)) })?;
    if out_rotation != 0 {
        video_out.SetUINT32(&MF_MT_VIDEO_ROTATION, out_rotation)?;
    }
    let video_sink = writer.AddStream(&video_out)?;
    // No B-frames: with them Windows' MP4 writer shows the first frame one frame late, so the
    // sound runs a frame ahead of the picture.
    let mut encoder = None;
    MFCreateAttributes(&mut encoder, 2)?;
    let encoder = encoder.ok_or_else(|| WinError::from_hresult(E_POINTER))?;
    encoder.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)?;
    encoder.SetUINT32(&CODECAPI_AVEncH264CABACEnable, 1)?;
    if pixels {
        let input = new_type(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, pack(ow, oh))?;
        input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, ow * 4)?; // positive: top-down rows
        input.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        writer.SetInputMediaType(video_sink, &input, &encoder)?;
    } else {
        writer.SetInputMediaType(video_sink, &decoded, &encoder)?;
    }

    // Sound (optional). A track Windows can't convert is left out; the report says so when it
    // is the first one (the one the editor plays).
    let mut report = ExportReport::default();
    let keep_pitch = edit.keep_pitch && edit.speed != 1.0;
    let shape = edit.shapes_sound().then(|| SoundShape::of(edit, saved_seconds));
    let mut tracks: Vec<Track> = Vec::new();
    for (i, &(stream, plan)) in plans.iter().enumerate() {
        let mut track = Track { stream, sink: 0, shaping: None, stretched: None, end: 0, open: true };
        let added = match plan {
            SoundPlan::Copy => crate::transcode::copy_audio(&reader, &writer, stream),
            SoundPlan::Encode(bytes) => match add_audio(&reader, &writer, stream, edit.speed, bytes, keep_pitch) {
                Ok((_, pcm)) if keep_pitch && !matches!(pcm.bits, 16 | 24 | 32) => Err(WinError::from_hresult(MF_E_INVALIDMEDIATYPE)),
                Ok((sink, pcm)) => {
                    if keep_pitch {
                        let stretcher = crate::video_stretch::Stretcher::new(pcm.channels as usize, pcm.rate.round() as u32, edit.speed);
                        track.stretched = Some(Stretched { stretcher, pcm, shape, base: None, written: 0 });
                    } else if shape.is_some() {
                        track.shaping = Some(pcm);
                    }
                    Ok(sink)
                }
                Err(e) => Err(e),
            },
        };
        match added {
            Ok(sink) => tracks.push(Track { sink, ..track }),
            Err(e) => {
                eprintln!("lumen: sound track {} of {} left out of the edited video: {e}", i + 1, source.display());
                report.sound_left_out |= i == 0;
                reader.SetStreamSelection(stream, false)?;
            }
        }
    }

    let retime = |saved: i64| (saved as f64 / edit.speed) as i64;
    // Marks sit on frame boundaries; a quarter frame of slack keeps rounded time stamps on the
    // right side of them.
    let slack = (HNS_PER_SECOND * 0.25 / fps) as i64;

    // Frames to work on as pixels go to one worker thread, in order, and come back in order:
    // decoding (Media Foundation, this thread) and the recipe overlap. COM objects stay here.
    std::thread::scope(|scope| -> Result<ExportReport, TranscodeError> {
        let (jobs, job_rx) = std::sync::mpsc::sync_channel::<(RgbaImage, i64, i64)>(PIPELINE_DEPTH);
        let (done_tx, done) = std::sync::mpsc::channel::<Result<(RgbaImage, i64, i64), MediaError>>();
        if pixels {
            let (geometry, recipe) = (&geometry, &edit.recipe);
            scope.spawn(move || {
                for (mut frame, t, l) in job_rx {
                    if let Some(hdr) = hdr {
                        crate::video_info::tonemap_frame(&mut frame, hdr, threads);
                    }
                    if done_tx.send(process(frame, geometry, recipe, threads).map(|out| (out, t, l))).is_err() {
                        break;
                    }
                }
            });
        } else {
            drop((job_rx, done_tx));
        }
        let write_frame = |r: Result<(RgbaImage, i64, i64), MediaError>| -> Result<(), TranscodeError> {
            let (out, t, l) = r.map_err(TranscodeError::Failed)?;
            if out.dimensions() != (ow, oh) {
                return Err(failed("the video changes size part-way through"));
            }
            writer.WriteSample(video_sink, &sample_of(&out, t, l)?)?;
            Ok(())
        };
        writer.BeginWriting()?;
        let mut video_open = true;
        let mut frames = 0u64;
        // The part the reader was last moved to.
        let mut sought = 0usize;
        while video_open || tracks.iter().any(|t| t.open) {
            if cancel.load(Ordering::Relaxed) {
                return Err(TranscodeError::Cancelled);
            }
            let (mut index, mut flags, mut time, mut sample) = (0u32, 0u32, 0i64, None);
            reader.ReadSample(ALL_STREAMS, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            let is_video = index == video;
            let track = tracks.iter().position(|t| t.stream == index);
            let (sink, open) = match track {
                Some(i) => (tracks[i].sink, &mut tracks[i].open),
                None if is_video => (video_sink, &mut video_open),
                None => continue,
            };
            if flags & ENDOFSTREAM != 0 {
                *open = false;
            }
            if !*open {
                continue;
            }
            let video_slack = if is_video { slack } else { 0 };
            let place = parts.place(time, video_slack);
            if place == Place::After {
                // Past the end of the last part: this stream is done, and it is no longer read.
                *open = false;
                reader.SetStreamSelection(index, false)?;
                continue;
            }
            if flags & STREAMTICK != 0 {
                if let Place::In(saved) = place {
                    writer.SendStreamTick(sink, retime(saved))?;
                }
            }
            let Some(sample) = sample else { continue };
            let length = sample.GetSampleDuration().unwrap_or(0);
            let saved = match place {
                Place::In(saved) => saved,
                // Sound that starts just before a part and runs into it is kept.
                Place::Before(i) if !is_video && time + length > parts.start(i) => parts.offset(i) + time - parts.start(i),
                Place::Before(i) => {
                    // A long gap between parts is skipped by seeking (once per part).
                    if is_video && can_seek && i > sought && parts.start(i) - time > hns(SEEK_GAP_S) {
                        sought = i;
                        if let Err(e) = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(parts.start(i))) {
                            eprintln!("lumen: seek to the next part failed, reading forward: {e}");
                            can_seek = false;
                        }
                    }
                    continue;
                }
                Place::After => continue,
            };
            let (mut new_time, mut new_length) = (retime(saved).max(0), (length as f64 / edit.speed) as i64);
            if let Some(i) = track {
                // Where two parts meet, sound must not overlap.
                if new_time < tracks[i].end && parts.len() > 1 {
                    continue;
                }
                tracks[i].end = new_time + new_length;
            }
            if is_video {
                if let Some(slots) = slots.as_mut() {
                    match slots.take(new_time) {
                        Some((t, l)) => (new_time, new_length) = (t, l),
                        None => continue, // dropped before any pixel work
                    }
                }
            }
            if is_video && pixels {
                // Decoding the next frames goes on while this one is worked on.
                let frame = frame_of(&sample, dw, dh)?;
                jobs.send((frame, new_time, new_length)).map_err(|_| failed("the frame worker stopped"))?;
                while let Ok(r) = done.try_recv() {
                    write_frame(r)?;
                }
            } else if is_video {
                writer.WriteSample(sink, &in_memory(&sample, new_time, new_length)?)?;
            } else if let Some(st) = track.and_then(|i| tracks[i].stretched.as_mut()) {
                st.push(&sample, new_time, &writer, sink)?;
            } else {
                if let (Some(pcm), Some(shape)) = (track.and_then(|i| tracks[i].shaping), &shape) {
                    shape_sample(&sample, pcm, new_time as f64 / HNS_PER_SECOND, shape)?;
                }
                sample.SetSampleTime(new_time)?;
                sample.SetSampleDuration(new_length)?;
                writer.WriteSample(sink, &sample)?;
            }
            if is_video {
                frames += 1;
                progress((saved as f64 / span).clamp(0.0, 1.0) as f32);
            }
        }
        // The frames still being worked on.
        drop(jobs);
        for r in done {
            write_frame(r)?;
        }
        if frames == 0 {
            return Err(failed("there are no frames in that part of the video"));
        }
        for t in tracks.iter_mut() {
            if let Some(st) = t.stretched.as_mut() {
                st.finish(&writer, t.sink)?;
            }
        }
        writer.Finalize()?;
        progress(1.0);
        Ok(report)
    })
}

/// Marks a file being written as hidden, so a partial export (a crash, a power cut) does not show
/// up as a broken video. The save unhides it before giving it its name.
pub(crate) fn hide(path: &Path) {
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
    if let Err(e) = crate::edit::output::set_attributes(path, FILE_ATTRIBUTE_HIDDEN) {
        eprintln!("lumen: could not hide the partial file {}: {e}", path.display());
    }
}

/// Decodes the sound to PCM and encodes AAC at `bytes` per second. With `speed` ≠ 1 the PCM is
/// declared `speed` times faster than it is, so it plays in step with the video (and its pitch
/// follows), unless `stretched`: then the samples are time-stretched before they are written,
/// and the PCM keeps its own rate.
pub(crate) unsafe fn add_audio(
    reader: &IMFSourceReader,
    writer: &IMFSinkWriter,
    audio: u32,
    speed: f64,
    bytes: u32,
    stretched: bool,
) -> Result<(u32, Pcm), WinError> {
    let speed = if stretched { 1.0 } else { speed };
    reader.SetCurrentMediaType(audio, None, &new_type(&MFMediaType_Audio, &MFAudioFormat_PCM)?)?;
    let pcm = reader.GetCurrentMediaType(audio)?;
    let rate = pcm.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
    let channels = pcm.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
    let format = Pcm { bits: pcm.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16), channels, rate: rate as f64 * speed };
    let out = new_type(&MFMediaType_Audio, &MFAudioFormat_AAC)?;
    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, if rate == 44_100 && speed == 1.0 { 44_100 } else { 48_000 })?;
    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, if channels == 1 { 1 } else { 2 })?;
    out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
    let sink = writer.AddStream(&out)?;
    let input = if speed == 1.0 {
        pcm
    } else {
        let faster = MFCreateMediaType()?;
        pcm.CopyAllItems(&faster)?;
        let new_rate = ((rate as f64 * speed).round() as u32).max(1);
        let block = pcm.GetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT)?;
        faster.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, new_rate)?;
        faster.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, new_rate * block)?;
        faster
    };
    writer.SetInputMediaType(sink, &input, None)?;
    Ok((sink, format))
}

/// What the editor needs to know about a video before editing it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditProbe {
    pub fps: Option<f64>,
    /// "HDR10" or "HLG": the saved copy is SDR.
    pub hdr: Option<String>,
    /// "none", "ok" (it can be kept) or "unsupported" (Windows can't convert it: saved silent).
    pub sound: String,
    /// The picture can be copied without re-encoding (H.264/HEVC video in MP4/MOV).
    pub lossless_video: bool,
    /// The sound can be copied as it is (AAC, or there is none). A lossless cut needs this, or the
    /// sound removed.
    pub lossless_sound: bool,
}

/// Looks at `path` the way the exporter will read it.
pub fn probe(path: &Path) -> Result<EditProbe, MediaError> {
    let mf_error = |e: WinError| MediaError::Unsupported(format!("Windows can't read this video: {}", crate::transcode::mf_text(&e)));
    let _mf = MfSession::start().map_err(mf_error)?;
    unsafe {
        let reader = open_reader(path, false).map_err(mf_error)?;
        let (video, audio) = find_streams(&reader);
        let video = video.ok_or_else(|| MediaError::Unsupported("the file has no video Windows can read".into()))?;
        let native = reader.GetNativeMediaType(video, 0).map_err(mf_error)?;
        let src = SourceVideo::of(&native).map_err(mf_error)?;
        let codec = native.GetGUID(&MF_MT_SUBTYPE).ok();
        let hdr = match native.GetUINT32(&MF_MT_TRANSFER_FUNCTION).ok().map(|v| v as i32) {
            Some(v) if v == MFVideoTransFunc_2084.0 => Some("HDR10".to_string()),
            Some(v) if v == MFVideoTransFunc_HLG.0 => Some("HLG".to_string()),
            _ => None,
        };
        let (sound, aac) = match audio {
            None => ("none", false),
            Some(a) => {
                let aac = crate::transcode::can_copy_audio(&reader, a);
                // The exporter decodes to PCM unless it copies AAC; check that it can.
                let pcm = new_type(&MFMediaType_Audio, &MFAudioFormat_PCM).and_then(|t| reader.SetCurrentMediaType(a, None, &t));
                match pcm {
                    Ok(()) => ("ok", aac),
                    Err(_) if aac => ("ok", aac),
                    Err(e) => {
                        eprintln!("lumen: the sound of {} can't be converted: {e}", path.display());
                        ("unsupported", false)
                    }
                }
            }
        };
        let container_ok = crate::video_cut::is_mp4_family(path);
        let codec_ok = codec.is_some_and(|g| g == MFVideoFormat_H264 || g == MFVideoFormat_HEVC);
        Ok(EditProbe {
            fps: Some(timeline(path).fps(src.fps)).filter(|f| f.is_finite() && *f > 0.0),
            hdr,
            sound: sound.to_string(),
            lossless_video: container_ok && codec_ok,
            lossless_sound: audio.is_none() || aac,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::recipe::Rect;

    fn edit() -> VideoEdit {
        VideoEdit::default()
    }

    #[test]
    fn validates_times_speed_and_sizes() {
        assert!(edit().validate().is_ok());
        assert!(edit().is_unchanged());
        assert!(!VideoEdit { mute: true, ..edit() }.is_unchanged());
        assert!(!VideoEdit { max_edge: Some(720), ..edit() }.is_unchanged());
        assert!(!VideoEdit { target_bytes: Some(25_000_000), ..edit() }.is_unchanged());
        assert!(VideoEdit { start: -1.0, ..edit() }.validate().is_err());
        assert!(VideoEdit { start: 2.0, end: Some(2.05), ..edit() }.validate().is_err());
        assert!(VideoEdit { start: 2.0, end: Some(3.0), ..edit() }.validate().is_ok());
        assert!(VideoEdit { speed: 5.0, ..edit() }.validate().is_err());
        assert!(VideoEdit { speed: f64::NAN, ..edit() }.validate().is_err());
        assert!(VideoEdit { max_edge: Some(10), ..edit() }.validate().is_err());
        assert!(VideoEdit { target_bytes: Some(10), ..edit() }.validate().is_err());
        let parsed: VideoEdit = serde_json::from_str(r#"{"start":1.5,"end":null}"#).unwrap();
        assert_eq!(parsed, VideoEdit { start: 1.5, ..edit() });
        let parsed: VideoEdit = serde_json::from_str(r#"{"maxEdge":720,"targetBytes":25000000,"lossless":false}"#).unwrap();
        assert_eq!((parsed.max_edge, parsed.target_bytes), (Some(720), Some(25_000_000)));
    }

    /// Times a re-encode of a real file:
    /// `LUMEN_FILE=<video> LUMEN_OUT=<mp4> LUMEN_END=20 [LUMEN_FLIP=1] cargo test --release --lib encode_real -- --ignored --nocapture`
    /// (`LUMEN_FLIP` takes the pixel path: every frame is worked on.)
    #[test]
    #[ignore = "needs a real file"]
    fn encode_real() {
        let source = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        let target = std::path::PathBuf::from(std::env::var("LUMEN_OUT").unwrap());
        let end = std::env::var("LUMEN_END").ok().and_then(|e| e.parse().ok());
        let recipe = Recipe { flip_h: std::env::var_os("LUMEN_FLIP").is_some(), ..Recipe::default() };
        // `LUMEN_SPEED=2`, `LUMEN_PITCH=1` (keep the pitch) and `LUMEN_VOLUME=-6` change the sound.
        let num = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok());
        let edit = VideoEdit {
            end,
            recipe,
            speed: num("LUMEN_SPEED").unwrap_or(1.0),
            keep_pitch: std::env::var_os("LUMEN_PITCH").is_some(),
            volume_db: num("LUMEN_VOLUME").unwrap_or(0.0),
            ..VideoEdit::default()
        };
        let _ = std::fs::remove_file(&target);
        let started = std::time::Instant::now();
        let got = export(&source, &target, &edit, 8, &AtomicBool::new(false), &|_| {});
        println!("export: {got:?} in {:.2} s", started.elapsed().as_secs_f64());
    }

    #[test]
    fn several_parts_are_validated_and_can_be_copied() {
        let two = vec![Span { start: 1.0, end: 2.0 }, Span { start: 3.0, end: 5.0 }];
        let e = VideoEdit { segments: two.clone(), ..edit() };
        assert!(e.validate().is_ok());
        assert!(!e.is_unchanged());
        assert!(e.can_be_lossless());
        assert_eq!(e.parts(), vec![(1.0, Some(2.0)), (3.0, Some(5.0))]);
        assert!(VideoEdit { segments: two.clone(), lossless: true, ..edit() }.validate().is_ok());
        // A volume change only touches the sound: the picture is still copied.
        assert!(VideoEdit { segments: two.clone(), lossless: true, volume_db: 3.0, ..edit() }.validate().is_ok());
        assert!(VideoEdit { segments: vec![two[0]], ..edit() }.validate().is_err());
        let overlap = vec![Span { start: 1.0, end: 3.5 }, Span { start: 3.0, end: 5.0 }];
        assert!(VideoEdit { segments: overlap, ..edit() }.validate().is_err());
        let short = vec![Span { start: 1.0, end: 1.05 }, Span { start: 3.0, end: 5.0 }];
        assert!(VideoEdit { segments: short, ..edit() }.validate().is_err());
        assert_eq!(VideoEdit { start: 2.0, ..edit() }.parts(), vec![(2.0, None)]);
        let parsed: VideoEdit = serde_json::from_str(r#"{"segments":[{"start":1,"end":2},{"start":3,"end":5}]}"#).unwrap();
        assert_eq!(parsed.segments, two);
    }

    #[test]
    fn sound_volume_and_fades() {
        let e = VideoEdit { volume_db: -6.0, fade_in: 1.0, fade_out: 2.0, ..edit() };
        assert!(e.validate().is_ok());
        assert!(e.shapes_sound() && !e.is_unchanged() && e.can_be_lossless());
        // From the first frame the picture is copied without being asked; a later start is not.
        assert!(e.copies_picture_unasked());
        assert!(!VideoEdit { start: 1.0, ..e.clone() }.copies_picture_unasked());
        assert!(!VideoEdit { lossless: true, ..e.clone() }.copies_picture_unasked());
        assert!(VideoEdit { end: Some(4.0), mute: true, ..edit() }.copies_picture_unasked());
        assert!(!VideoEdit { speed: 2.0, ..edit() }.copies_picture_unasked());
        assert!(VideoEdit { volume_db: 30.0, ..edit() }.validate().is_err());
        assert!(VideoEdit { fade_out: 11.0, ..edit() }.validate().is_err());
        assert!(VideoEdit { fade_in: f64::NAN, ..edit() }.validate().is_err());
        let s = SoundShape::of(&e, 10.0);
        assert!((s.gain - 0.501).abs() < 0.001);
        assert_eq!(s.at(0.0), 0.0);
        assert!((s.at(0.5) - s.gain * 0.5).abs() < 1e-6);
        assert_eq!(s.at(5.0), s.gain);
        assert!((s.at(9.0) - s.gain * 0.5).abs() < 1e-6);
        assert_eq!(s.at(10.0), 0.0);
        let parsed: VideoEdit = serde_json::from_str(r#"{"volumeDb":3,"fadeIn":0.5,"fadeOut":1}"#).unwrap();
        assert_eq!((parsed.volume_db, parsed.fade_in, parsed.fade_out), (3.0, 0.5, 1.0));
    }

    #[test]
    fn pcm_round_trips_through_floats() {
        for bits in [16, 24, 32] {
            let x = [0.5f32, -0.25, 0.0, -1.0];
            let bytes = f32_to_pcm(&x, bits);
            assert_eq!(bytes.len(), x.len() * bits as usize / 8);
            let back = pcm_to_f32(&bytes, bits);
            assert!(x.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-4), "{bits}: {back:?}");
        }
        // Over full scale is clipped.
        assert_eq!(pcm_to_f32(&f32_to_pcm(&[2.0], 16), 16)[0], 32_767.0 / 32_768.0);
        assert!(pcm_to_f32(&[1, 2, 3], 8).is_empty());
        let parsed: VideoEdit = serde_json::from_str(r#"{"speed":2,"keepPitch":true}"#).unwrap();
        assert!(parsed.keep_pitch);
    }

    #[test]
    fn pcm_is_scaled_and_clipped() {
        let loud = SoundShape { gain: 2.0, fade_in: 0.0, fade_out: 0.0, total: 10.0 };
        // 16-bit stereo: one frame of (1000, -20000).
        let mut d: Vec<u8> = [1000i16, -20000].iter().flat_map(|v| v.to_le_bytes()).collect();
        shape_pcm(&mut d, Pcm { bits: 16, channels: 2, rate: 48_000.0 }, 0.0, &loud);
        assert_eq!(i16::from_le_bytes([d[0], d[1]]), 2000);
        assert_eq!(i16::from_le_bytes([d[2], d[3]]), i16::MIN);
        // 24-bit mono, halved.
        let half = SoundShape { gain: 0.5, ..loud };
        let mut d = (-1_000_000i32).to_le_bytes()[..3].to_vec();
        shape_pcm(&mut d, Pcm { bits: 24, channels: 1, rate: 48_000.0 }, 0.0, &half);
        assert_eq!(i32::from_le_bytes([0, d[0], d[1], d[2]]) >> 8, -500_000);
        // A fade in: the first frame is silent, a later one is not.
        let fade = SoundShape { gain: 1.0, fade_in: 1.0, fade_out: 0.0, total: 10.0 };
        let mut d: Vec<u8> = [1000i16, 1000].iter().flat_map(|v| v.to_le_bytes()).collect();
        shape_pcm(&mut d, Pcm { bits: 16, channels: 1, rate: 2.0 }, 0.0, &fade);
        assert_eq!(i16::from_le_bytes([d[0], d[1]]), 0);
        assert_eq!(i16::from_le_bytes([d[2], d[3]]), 500);
    }

    #[test]
    fn the_grabbed_frame_is_the_one_shown_at_the_time() {
        // 25 fps: frames of 400 000 at 0, 400 000, 800 000.
        assert!(!shows(0, 400_000, 400_000));
        assert!(shows(400_000, 400_000, 400_000));
        assert!(shows(400_000, 400_000, 799_999));
        // A frame without a length still ends after its own time.
        assert!(shows(5, 0, 5));
        assert!(!shows(4, 0, 5));
    }

    #[test]
    fn marks_snap_to_the_frames_they_show() {
        // 25 fps from 0: frames start every 400 000.
        let g = FrameGrid { t0: 0, fps: 25.0 };
        assert_eq!(g.start_of(5_000_000), 4_800_000); // 0.5 s shows the frame from 0.48 s
        assert_eq!(g.start_of(5_200_000), 5_200_000);
        assert_eq!(g.start_of(5_199_000), 5_200_000); // rounding just below a frame start
        assert_eq!(g.end_of(15_000_000), 15_200_000); // the frame shown at 1.5 s is the last one kept
        assert_eq!(g.end_of(14_800_000), 14_800_000);
        assert_eq!(g.end_of(14_801_000), 14_800_000);
        // An offset timeline and an unknown rate.
        let g = FrameGrid { t0: 1_000, fps: 25.0 };
        assert_eq!(g.start_of(5_001_000), 4_801_000);
        let none = FrameGrid { t0: 0, fps: f64::NAN };
        assert_eq!((none.start_of(123), none.end_of(456)), (123, 456));
    }

    #[test]
    fn parts_place_times_on_the_saved_timeline() {
        let p = Parts::new(vec![(100, Some(200)), (500, Some(600)), (800, None)]);
        assert_eq!(p.place(50, 0), Place::Before(0));
        assert_eq!(p.place(100, 0), Place::In(0));
        assert_eq!(p.place(150, 0), Place::In(50));
        assert_eq!(p.place(200, 0), Place::Before(1));
        assert_eq!(p.place(550, 0), Place::In(150));
        assert_eq!(p.place(900, 0), Place::In(300));
        // A frame stamped just before a mark counts as inside (and starts at the part's start).
        assert_eq!(p.place(495, 10), Place::In(100));
        assert_eq!(p.place(195, 10), Place::Before(1));
        assert_eq!((p.start(1), p.offset(1), p.offset(2), p.len()), (500, 100, 200, 3));
        assert_eq!(p.total(Some(1000)), Some(400));
        assert_eq!(p.total(None), None);
        let closed = Parts::new(vec![(0, Some(10)), (20, Some(30))]);
        assert_eq!(closed.place(30, 0), Place::After);
        assert_eq!(closed.total(None), Some(20));
    }

    #[test]
    fn lossless_allows_only_trim_rotate_and_sound_changes() {
        let rot = Recipe { rotate: 90, ..Recipe::default() };
        assert!(VideoEdit { recipe: rot.clone(), mute: true, start: 1.0, lossless: true, ..edit() }.validate().is_ok());
        assert!(VideoEdit { speed: 2.0, lossless: true, ..edit() }.validate().is_err());
        assert!(VideoEdit { max_edge: Some(720), lossless: true, ..edit() }.validate().is_err());
        let flipped = Recipe { flip_h: true, ..Recipe::default() };
        assert!(VideoEdit { recipe: flipped, lossless: true, ..edit() }.validate().is_err());
        let bright = Recipe { brightness: 0.1, ..Recipe::default() };
        assert!(!VideoEdit { recipe: bright, ..edit() }.can_be_lossless());
        assert!(VideoEdit { recipe: rot, ..edit() }.can_be_lossless());
    }

    #[test]
    fn frames_are_turned_upright_cropped_and_made_even() {
        let frame = RgbaImage::from_fn(6, 4, |x, _| image::Rgba([x as u8 * 40, 0, 0, 255]));
        let g = |rotation| Geometry { rotation, ..Geometry::plain(6, 4) };
        // Rotation only: 6x4 becomes 4x6.
        assert_eq!(process(frame.clone(), &g(90), &Recipe::default(), 1).unwrap().dimensions(), (4, 6));
        // A crop to half the width (3 px) is made even (2 px).
        let half = Recipe { crop: Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }, ..Recipe::default() };
        assert_eq!(process(frame, &g(0), &half, 1).unwrap().dimensions(), (2, 4));
    }

    #[test]
    fn the_display_aperture_cuts_the_coded_rows_off() {
        // 1920x1080 shown of a coded 1920x1088 frame; the bottom 8 rows are junk (red).
        let frame = RgbaImage::from_fn(16, 12, |_, y| image::Rgba(if y >= 10 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }));
        let area = visible_area(16, 12, Some(Area { x: 0, y: 0, w: 16, h: 10 }));
        assert_eq!(area, Area { x: 0, y: 0, w: 16, h: 10 });
        let g = Geometry { area, ..Geometry::plain(16, 12) };
        let out = process(frame, &g, &Recipe::default(), 1).unwrap();
        assert_eq!(out.dimensions(), (16, 10));
        assert!(out.pixels().all(|p| p.0 == [0, 0, 255, 255]));
        // An aperture outside the frame (or the whole frame) is ignored.
        assert_eq!(visible_area(16, 12, Some(Area { x: 4, y: 0, w: 16, h: 12 })), Area { x: 0, y: 0, w: 16, h: 12 });
        assert_eq!(visible_area(16, 12, None), Area { x: 0, y: 0, w: 16, h: 12 });
    }

    #[test]
    fn aperture_blobs_parse() {
        let mut blob = vec![0u8; 16];
        blob[2..4].copy_from_slice(&8i16.to_le_bytes());
        blob[8..12].copy_from_slice(&1920i32.to_le_bytes());
        blob[12..16].copy_from_slice(&1080i32.to_le_bytes());
        assert_eq!(parse_area(&blob), Some(Area { x: 8, y: 0, w: 1920, h: 1080 }));
        assert_eq!(parse_area(&blob[..10]), None);
        blob[12..16].copy_from_slice(&0i32.to_le_bytes());
        assert_eq!(parse_area(&blob), None);
    }

    #[test]
    fn anamorphic_pixels_become_square() {
        // DV NTSC: 720 wide at 32:27 is 853 wide in square pixels; 1:1 and near-1 stay.
        assert_eq!(square_width(720, (32, 27)), Some(853));
        assert_eq!(square_width(720, (1, 1)), None);
        assert_eq!(square_width(1920, (0, 0)), None);
        assert_eq!(square_width(1000, (1001, 1000)), None);
        let frame = RgbaImage::new(720, 480);
        let g = Geometry { square_w: square_width(720, (32, 27)), ..Geometry::plain(720, 480) };
        assert_eq!(process(frame, &g, &Recipe::default(), 1).unwrap().dimensions(), (852, 480));
    }

    #[test]
    fn size_limits_fit_the_longer_side() {
        assert_eq!(fit_edge(1920, 1080, Some(1280)), (1280, 720));
        assert_eq!(fit_edge(1080, 1920, Some(854)), (480, 854));
        assert_eq!(fit_edge(640, 360, Some(1280)), (640, 360)); // never enlarged
        assert_eq!(fit_edge(1920, 1080, None), (1920, 1080));
        let g = Geometry { max_edge: Some(4), ..Geometry::plain(8, 6) };
        assert_eq!(process(RgbaImage::new(8, 6), &g, &Recipe::default(), 1).unwrap().dimensions(), (4, 2));
    }

    #[test]
    fn sped_up_video_keeps_a_sane_frame_rate() {
        assert_eq!(output_fps(60.0, 4.0), 60.0);
        assert_eq!(output_fps(30.0, 4.0), 30.0);
        assert_eq!(output_fps(24.0, 2.0), 30.0);
        assert_eq!(output_fps(30.0, 1.0), 30.0);
        assert_eq!(output_fps(120.0, 2.0), 60.0);
        assert_eq!(output_fps(120.0, 1.0), 120.0); // a plain trim keeps slow-motion frames
        assert_eq!(output_fps(30.0, 0.5), 15.0);
        assert_eq!(output_fps(f64::NAN, 1.0), 30.0);
    }

    #[test]
    fn slots_keep_one_frame_per_output_frame() {
        // 60 fps at 4x: source frames arrive every 1/240 s of output time; 60 fps keeps every 4th.
        let mut s = Slots::new(60.0);
        let step = HNS_PER_SECOND / 240.0;
        let kept: Vec<usize> = (0..16).filter(|i| s.take((*i as f64 * step) as i64).is_some()).collect();
        assert_eq!(kept, vec![0, 4, 8, 12]);
        // Time stamps rounded a little low still land in their slot.
        let mut s = Slots::new(30.0);
        assert_eq!(s.take(0), Some((0, 333_333)));
        assert_eq!(s.take(333_300), Some((333_333, 333_333)));
        assert_eq!(s.take(400_000), None);
        assert_eq!(s.take(666_666), Some((666_666, 333_333)));
    }

    #[test]
    fn bit_rates_follow_the_source_and_the_size_limit() {
        let hd = edit_bitrate(1920, 1080, 30.0, None);
        assert!((7_000_000..8_000_000).contains(&hd), "{hd}");
        // A low-rate source (0.05 bpp) is not inflated; a rich one is capped by the formula.
        let low = edit_bitrate(1920, 1080, 30.0, Some(0.05));
        assert!((3_000_000..3_500_000).contains(&low), "{low}");
        assert_eq!(edit_bitrate(1920, 1080, 30.0, Some(1.0)), hd);
        assert_eq!(edit_bitrate(7680, 4320, 60.0, None), MAX_VIDEO_BITRATE);
        assert_eq!(edit_bitrate(160, 90, 30.0, None), MIN_VIDEO_BITRATE);
        // 25 MB for 60 s with 128 kbit/s sound: about 3.1 Mbit/s of video.
        let v = limited_bitrate(25_000_000, 60.0, 128_000).unwrap();
        assert!((3_000_000..3_200_000).contains(&v), "{v}");
        assert!(limited_bitrate(1_000_000, 600.0, 128_000).is_err());
    }

    #[test]
    fn a_size_limit_never_raises_the_bit_rate() {
        // 30 s of 1080p30 at 17 Mbit/s (about 0.27 bpp), saved with a 100 MB limit: the limit alone
        // would allow about 25.7 Mbit/s, more than the source and than no limit at all.
        let hd = (1920, 1080, 30.0);
        let src = Some(17_000_000.0 / (1920.0 * 1080.0 * 30.0));
        let free = chosen_bitrate(None, 30.0, 128_000, hd, src).unwrap();
        let limited = chosen_bitrate(Some(100_000_000), 30.0, 128_000, hd, src).unwrap();
        assert!(limited_bitrate(100_000_000, 30.0, 128_000).unwrap() > 25_000_000);
        assert_eq!(limited, free);
        assert!(free < 8_000_000, "{free}");
        // A tight limit still lowers it.
        let tight = chosen_bitrate(Some(5_000_000), 30.0, 128_000, hd, src).unwrap();
        assert!(tight < 1_200_000, "{tight}");
        assert!(chosen_bitrate(Some(1_000_000), 600.0, 128_000, hd, src).is_err());
    }

    #[test]
    fn the_timeline_starts_at_the_first_stamped_frame() {
        // MP4 with B-frames: the first frame is shown 2 frames late; lengths are 1/30 s.
        let mp4 = Timeline::from_samples(&[(Some(666_666), Some(333_333)), (Some(1_666_666), Some(333_333)), (Some(999_999), Some(333_333))]);
        assert_eq!(mp4, Timeline { t0: 666_666, frame: Some(333_333) });
        assert_eq!(mp4.fps(30.0), 30.0);
        // MPEG-TS: only key frames carry a time, with a length of 1.
        let ts = Timeline::from_samples(&[(Some(7_800_000), Some(1)), (None, None), (None, None)]);
        assert_eq!(ts, Timeline { t0: 7_800_000, frame: None });
        assert_eq!(ts.fps(25.0), 25.0);
        // An MKV that declares 15 fps for 30 fps frames.
        let mkv = Timeline::from_samples(&[(Some(0), Some(333_333)), (Some(1_000_000), Some(333_333))]);
        assert!((mkv.fps(15.0) - 30.0).abs() < 0.01);
        assert_eq!(Timeline::from_samples(&[]), Timeline::default());
        assert_eq!(Timeline::from_samples(&[(Some(-20_000), Some(333_333))]).t0, 0);
    }

    #[test]
    fn channel_swap_handles_any_length() {
        let src: Vec<u8> = (0..44u8).collect(); // 11 pixels: two 16-byte blocks and 3 left over
        let mut dst = vec![0u8; 44];
        bgra_to_rgba(&src, &mut dst);
        for (d, s) in dst.chunks_exact(4).zip(src.chunks_exact(4)) {
            assert_eq!(d, [s[2], s[1], s[0], 255]);
        }
    }

    #[test]
    fn missing_file_fails_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.mp4");
        let r = export(&dir.path().join("nope.mp4"), &out, &edit(), 1, &AtomicBool::new(false), &|_| {});
        assert!(matches!(r, Err(TranscodeError::Failed(_))), "{r:?}");
        assert!(!out.exists());
        assert!(probe(&dir.path().join("nope.mp4")).is_err());
    }

    /// `LUMEN_VIDEO_SAMPLES=<folder> [LUMEN_VIDEO_OUT=<folder>] cargo test --lib edits_sample_videos -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a folder of sample videos"]
    fn edits_sample_videos() {
        let dir = std::path::PathBuf::from(std::env::var("LUMEN_VIDEO_SAMPLES").expect("LUMEN_VIDEO_SAMPLES"));
        let out_dir = tempfile::tempdir().unwrap();
        let crop = Recipe { crop: Rect { x: 0.25, y: 0.0, w: 0.5, h: 1.0 }, brightness: 0.2, ..Recipe::default() };
        let only = std::env::var("LUMEN_VIDEO_CASES").ok();
        let cases = [
            ("trim", VideoEdit { start: 1.0, end: Some(2.5), ..edit() }),
            ("trim_hevc", VideoEdit { start: 2.0, ..edit() }),
            ("crop", VideoEdit { recipe: crop.clone(), end: Some(2.0), ..edit() }),
            ("cropall", VideoEdit { recipe: crop.clone(), ..edit() }),
            ("rot", VideoEdit { recipe: Recipe { rotate: 90, ..Recipe::default() }, mute: true, ..edit() }),
            ("fast", VideoEdit { speed: 4.0, ..edit() }),
            ("small", VideoEdit { max_edge: Some(480), end: Some(3.0), ..edit() }),
            ("limit", VideoEdit { target_bytes: Some(300_000), ..edit() }),
            ("cut", VideoEdit { start: 1.5, end: Some(4.0), lossless: true, ..edit() }),
            ("pitch", VideoEdit { speed: 2.0, keep_pitch: true, end: Some(4.0), ..edit() }),
            ("louder", VideoEdit { volume_db: 6.0, fade_in: 1.0, fade_out: 1.0, end: Some(4.0), ..edit() }),
            ("gif", VideoEdit { gif: Some(crate::video_gif::GifOptions { edge: 320, fps: 15 }), start: 1.0, end: Some(3.0), ..edit() }),
            ("parts", VideoEdit { segments: vec![Span { start: 0.5, end: 1.5 }, Span { start: 3.0, end: 4.0 }], ..edit() }),
            ("cutrot", VideoEdit { recipe: Recipe { rotate: 90, ..Recipe::default() }, lossless: true, ..edit() }),
            ("all", VideoEdit { recipe: crop, start: 0.5, end: Some(3.0), speed: 0.5, ..edit() }),
        ];
        for entry in std::fs::read_dir(&dir).unwrap() {
            let src = entry.unwrap().path();
            for (name, e) in &cases {
                if only.as_ref().is_some_and(|o| !o.split(',').any(|c| c == *name)) {
                    continue;
                }
                let ext = if e.gif.is_some() { "gif" } else { "mp4" };
                let out = out_dir.path().join(format!("{}.{name}.{ext}", src.file_name().unwrap().to_string_lossy()));
                let t = std::time::Instant::now();
                let r = export(&src, &out, e, crate::edit::available_threads(), &AtomicBool::new(false), &|_| {});
                println!("{} {name}: {r:?} in {:?}", src.display(), t.elapsed());
                if let Ok(keep) = std::env::var("LUMEN_VIDEO_OUT") {
                    if out.exists() {
                        let keep = std::path::Path::new(&keep).join(out.file_name().unwrap());
                        std::fs::copy(&out, &keep).unwrap();
                        crate::edit::output::set_attributes(&keep, windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL).unwrap();
                    }
                }
            }
        }
    }
}
