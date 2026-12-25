//! The video editor's timeline thumbnails: `count` frames spread over a video, each cropped to fill
//! a `tile_w` x `tile_h` tile and packed side by side into one JPEG. One source reader seeks from
//! frame to frame (the key frame at or before each time, which is all a strip needs); a decoder
//! that refuses seeks once its output type is set (HEVC) gets a fresh reader per frame. Made in
//! Rust so the web layer only shows one picture. No Tauri dependency.

use std::path::Path;

use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::RgbaImage;
use windows::core::{Error as WinError, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use crate::error::MediaError;
use crate::transcode::{even, find_streams, new_type, pack, unpack, MfSession, ALL_STREAMS, ENDOFSTREAM};
use crate::video_edit::{duration_of, hns, open_reader, timeline, HNS_PER_SECOND};
use crate::video_info::{frame_of, set_rgb_output};

pub const MAX_TILES: u32 = 64;
pub const MAX_TILE_SIDE: u32 = 512;
/// Samples read after a seek before a frame is given up on.
const MAX_READS: usize = 64;

fn mf_error(e: WinError) -> MediaError {
    MediaError::Unsupported(format!("Windows can't read this video: {}", crate::transcode::mf_text(&e)))
}

/// Where the `count` tiles are taken: the middle of each of `count` equal stretches of `duration`.
pub(crate) fn tile_times(duration: f64, count: u32) -> Vec<f64> {
    (0..count).map(|i| duration * (i as f64 + 0.5) / count as f64).collect()
}

/// The part of a `w` x `h` picture that fills a tile of aspect `tw` / `th` (centred).
pub(crate) fn cover_crop(w: u32, h: u32, tw: u32, th: u32) -> (u32, u32, u32, u32) {
    let (w, h, tw, th) = (w.max(1) as f64, h.max(1) as f64, tw.max(1) as f64, th.max(1) as f64);
    if w / h > tw / th {
        let cw = (h * tw / th).round().clamp(1.0, w);
        (((w - cw) / 2.0) as u32, 0, cw as u32, h as u32)
    } else {
        let ch = (w * th / tw).round().clamp(1.0, h);
        (0, ((h - ch) / 2.0) as u32, w as u32, ch as u32)
    }
}

fn fill_tile(frame: &RgbaImage, tw: u32, th: u32) -> Result<RgbaImage, MediaError> {
    let (x, y, w, h) = cover_crop(frame.width(), frame.height(), tw, th);
    let part = image::imageops::crop_imm(frame, x, y, w, h).to_image();
    let src = fast_image_resize::images::ImageRef::new(part.width(), part.height(), part.as_raw(), PixelType::U8x4)
        .map_err(|e| MediaError::Decode(format!("strip resize: {e}")))?;
    let mut dst = Image::new(tw, th, PixelType::U8x4);
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new().resize(&src, &mut dst, &opts).map_err(|e| MediaError::Decode(format!("strip resize: {e}")))?;
    RgbaImage::from_raw(tw, th, dst.into_vec()).ok_or_else(|| MediaError::Decode("strip: bad tile size".into()))
}

/// How the strip's frames are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// One reader seeks from frame to frame.
    Shared,
    /// The decoder refuses seeks once set up: a fresh reader per frame.
    Reopen,
    /// The source can't seek and FFmpeg is there: it takes each frame.
    Ffmpeg,
    /// The source can't seek and there is no FFmpeg: one reader reads through the video.
    Forward,
}

/// A reader set up to give small RGB32 frames of the video stream.
struct SmallReader {
    reader: IMFSourceReader,
    video: u32,
    size: (u32, u32),
    t0: i64,
    /// The seek to the first time worked (MPEG-TS and some AVI files can't seek).
    seeked: bool,
    /// The frames hold an HDR signal, to be tone-mapped.
    hdr: Option<crate::video_info::HdrFrames>,
}

impl SmallReader {
    /// Opens `path`, seeks to `first` (before the output type is set) and asks for frames about
    /// `long` pixels on their longer side.
    unsafe fn open(path: &Path, t0: i64, first: i64, long: u32) -> Result<SmallReader, WinError> {
        let reader = open_reader(path, true)?;
        let (video, _) = find_streams(&reader);
        let video = video.ok_or_else(|| WinError::from_hresult(MF_E_INVALIDSTREAMNUMBER))?;
        reader.SetStreamSelection(ALL_STREAMS, false)?;
        reader.SetStreamSelection(video, true)?;
        let native = reader.GetNativeMediaType(video, 0)?;
        let (nw, nh) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
        // The reader turns the frames upright by the file's rotation: ask for the turned size.
        let rotation = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360;
        let (nw, nh) = if matches!(rotation, 90 | 270) { (nh, nw) } else { (nw, nh) };
        let mut seeked = true;
        if first > t0 {
            if let Err(e) = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(first)) {
                eprintln!("lumen: strip seek failed, reading forward: {e}");
                seeked = false;
            }
        }
        let scale = (long as f64 / nw.max(nh).max(1) as f64).min(1.0);
        let (w, h) = (even(((nw as f64 * scale) as u32).max(2)), even(((nh as f64 * scale) as u32).max(2)));
        let want = new_type(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
        want.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        let hdr = set_rgb_output(&reader, video, &native, &want)?;
        let size = unpack(reader.GetCurrentMediaType(video)?.GetUINT64(&MF_MT_FRAME_SIZE)?);
        Ok(SmallReader { reader, video, size, t0, seeked, hdr })
    }

    /// The first frame the reader gives from where it is.
    unsafe fn next_frame(&self) -> Result<Option<RgbaImage>, WinError> {
        for _ in 0..MAX_READS {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            self.reader.ReadSample(self.video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if let Some(sample) = sample {
                return frame_of(&sample, self.size.0, self.size.1, self.hdr).map(Some);
            }
            if flags & ENDOFSTREAM != 0 {
                break;
            }
        }
        Ok(None)
    }

    /// Reads on to the frame shown `seconds` into the video (for a source that can't seek); the
    /// last frame when the video ends first.
    unsafe fn forward_to(&self, seconds: f64, cancelled: &dyn Fn() -> bool) -> Result<Option<RgbaImage>, WinError> {
        let target = self.t0 + hns(seconds);
        let mut last = None;
        while !cancelled() {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            self.reader.ReadSample(self.video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if let Some(sample) = sample {
                let length = sample.GetSampleDuration().unwrap_or(0);
                if crate::video_edit::shows(time, length, target) {
                    return frame_of(&sample, self.size.0, self.size.1, self.hdr).map(Some);
                }
                last = Some(sample);
            }
            if flags & ENDOFSTREAM != 0 {
                break;
            }
        }
        match last {
            Some(s) => frame_of(&s, self.size.0, self.size.1, self.hdr).map(Some),
            None => Ok(None),
        }
    }

    unsafe fn seek(&self, seconds: f64) -> Result<(), WinError> {
        self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(self.t0 + hns(seconds)))
    }
}

/// The strip of `count` tiles, each `tile_w` x `tile_h`, as one image. `cancelled` is checked
/// between frames. A frame that can't be read repeats the tile before it.
pub fn strip(path: &Path, count: u32, tile_w: u32, tile_h: u32, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, MediaError> {
    if !(1..=MAX_TILES).contains(&count) || !(8..=MAX_TILE_SIDE).contains(&tile_w) || !(8..=MAX_TILE_SIDE).contains(&tile_h) {
        return Err(MediaError::Unsupported("strip: bad tile count or size".into()));
    }
    let _mf = MfSession::start().map_err(mf_error)?;
    let mut out = RgbaImage::from_pixel(count * tile_w, tile_h, image::Rgba([14, 14, 15, 255]));
    unsafe {
        let t0 = timeline(path).t0;
        let probe = open_reader(path, false).map_err(mf_error)?;
        let duration = duration_of(&probe).map(|d| d as f64 / HNS_PER_SECOND).unwrap_or(0.0);
        drop(probe);
        let times = if duration > 0.0 { tile_times(duration, count) } else { vec![0.0] };
        // Frames a little larger than the tile, so the cover crop still has detail.
        let long = (tile_w.max(tile_h) * 2).min(MAX_TILE_SIDE * 2);
        let mut reader: Option<SmallReader> = None;
        let mut mode = Mode::Shared;
        let mut last: Option<RgbaImage> = None;
        for (i, &t) in times.iter().enumerate() {
            if cancelled() {
                return Err(MediaError::Io("cancelled".into()));
            }
            let before = mode;
            let frame = match mode {
                Mode::Ffmpeg => match crate::ffmpeg::key_frame_jpeg(path, t, long, cancelled) {
                    Ok(bytes) => image::load_from_memory(&bytes)
                        .map(|img| Some(img.to_rgba8()))
                        .map_err(|e| format!("ffmpeg frame: {e}")),
                    Err(crate::transcode::TranscodeError::Cancelled) => return Err(MediaError::Io("cancelled".into())),
                    Err(crate::transcode::TranscodeError::Failed(e)) => Err(e.to_string()),
                },
                Mode::Forward => match reader.as_ref() {
                    Some(r) => r.forward_to(t, cancelled).map_err(|e| e.to_string()),
                    None => Ok(None),
                },
                Mode::Shared | Mode::Reopen => (|| -> Result<Option<RgbaImage>, WinError> {
                    if let (Some(r), Mode::Shared) = (reader.as_ref(), mode) {
                        match r.seek(t) {
                            Ok(()) => return r.next_frame(),
                            Err(e) => {
                                eprintln!("lumen: strip seek refused, opening the video per frame: {e}");
                                mode = Mode::Reopen;
                            }
                        }
                    }
                    let r = SmallReader::open(path, t0, t0 + hns(t), long)?;
                    if !r.seeked {
                        // The source can't seek: FFmpeg seeks in it, else it is read through once.
                        mode = if crate::ffmpeg::tools().is_some() { Mode::Ffmpeg } else { Mode::Forward };
                        if mode == Mode::Ffmpeg {
                            return Ok(None);
                        }
                        let f = r.forward_to(t, cancelled);
                        reader = Some(r);
                        return f;
                    }
                    let f = r.next_frame();
                    if mode == Mode::Shared {
                        reader = Some(r);
                    }
                    f
                })()
                .map_err(|e| e.to_string()),
            };
            // The tile on which the switch to FFmpeg happens is taken by FFmpeg too.
            let frame = match (frame, mode) {
                (Ok(None), Mode::Ffmpeg) if before != Mode::Ffmpeg => crate::ffmpeg::key_frame_jpeg(path, t, long, cancelled)
                    .map_err(|e| match e {
                        crate::transcode::TranscodeError::Cancelled => "cancelled".to_string(),
                        crate::transcode::TranscodeError::Failed(e) => e.to_string(),
                    })
                    .and_then(|bytes| image::load_from_memory(&bytes).map(|img| Some(img.to_rgba8())).map_err(|e| format!("ffmpeg frame: {e}"))),
                (f, _) => f,
            };
            let tile = match frame {
                Ok(Some(f)) => Some(fill_tile(&f, tile_w, tile_h)?),
                Ok(None) => {
                    eprintln!("lumen: strip of {}: no frame at {t:.2}s", path.display());
                    None
                }
                Err(e) => {
                    if i == 0 {
                        return Err(MediaError::Unsupported(format!("Windows can't read this video: {e}")));
                    }
                    eprintln!("lumen: strip of {}: frame at {t:.2}s failed: {e}", path.display());
                    None
                }
            };
            // A frame that could not be read (often the last ones) shows the one before it.
            if let Some(tile) = tile.or_else(|| last.clone()) {
                image::imageops::replace(&mut out, &tile, (i as u32 * tile_w) as i64, 0);
                last = Some(tile);
            }
        }
    }
    Ok(out)
}

/// `img` as a JPEG of quality 75.
pub fn jpeg(img: &RgbaImage) -> Result<Vec<u8>, MediaError> {
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 75)
        .encode_image(&rgb)
        .map_err(|e| MediaError::Io(format!("encode JPEG: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_sit_in_the_middle_of_equal_stretches() {
        assert_eq!(tile_times(10.0, 4), vec![1.25, 3.75, 6.25, 8.75]);
        assert_eq!(tile_times(10.0, 1), vec![5.0]);
    }

    #[test]
    fn frames_are_cropped_to_fill_the_tile() {
        // 16:9 into a square: the middle square.
        assert_eq!(cover_crop(160, 90, 50, 50), (35, 0, 90, 90));
        // Portrait into a wide tile: a band across the middle.
        assert_eq!(cover_crop(90, 160, 128, 56), (0, 60, 90, 39));
        assert_eq!(cover_crop(128, 56, 128, 56), (0, 0, 128, 56));
        let tile = fill_tile(&RgbaImage::new(160, 90), 32, 14).unwrap();
        assert_eq!(tile.dimensions(), (32, 14));
    }

    #[test]
    fn bad_sizes_are_refused() {
        let none = |_: &str| false;
        let p = Path::new("C:\\missing.mp4");
        assert!(strip(p, 0, 64, 32, &|| none("")).is_err());
        assert!(strip(p, 8, 4, 32, &|| none("")).is_err());
        assert!(strip(p, 8, 64, 9999, &|| none("")).is_err());
    }

    #[test]
    fn strips_encode_as_jpeg() {
        let bytes = jpeg(&RgbaImage::new(64, 16)).unwrap();
        assert!(bytes.starts_with(&[0xFF, 0xD8]));
    }

    /// `LUMEN_FILE=<video> cargo test --lib video_strip_real -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn video_strip_real() {
        let p = std::path::PathBuf::from(std::env::var("LUMEN_FILE").unwrap());
        let t = std::time::Instant::now();
        let s = strip(&p, 16, 128, 56, &|| false).unwrap();
        println!("strip {}x{} in {:?}", s.width(), s.height(), t.elapsed());
        if let Ok(out) = std::env::var("LUMEN_STRIP_OUT") {
            std::fs::write(out, jpeg(&s).unwrap()).unwrap();
        }
    }
}
