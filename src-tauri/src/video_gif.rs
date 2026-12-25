//! Saving the kept parts of a video as an animated GIF: the same recipe on every frame, frames
//! taken at the GIF's own rate, the longer side fitted to a size, a palette per frame (NeuQuant),
//! looping forever. Reads with Windows Media Foundation like the MP4 export. No Tauri dependency.

use std::io::BufWriter;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame};
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use crate::error::MediaError;
use crate::transcode::{even, find_streams, new_type, pack, TranscodeError, ALL_STREAMS, ENDOFSTREAM};
use crate::video_edit::{
    duration_of, failed, hns, open_reader, process, timeline, FrameGrid, Geometry, Parts, Place, Slots, SourceVideo, VideoEdit,
    HNS_PER_SECOND,
};

pub const MIN_GIF_EDGE: u32 = 120;
pub const MAX_GIF_EDGE: u32 = 1280;
pub const MIN_GIF_FPS: u32 = 5;
pub const MAX_GIF_FPS: u32 = 30;
/// Longer GIFs get huge; a video is the better file for them.
pub const MAX_GIF_SECONDS: f64 = 30.0;
/// NeuQuant sampling: 1 is best and slowest, 30 fastest. 10 is image's default trade-off.
const QUANT_SPEED: i32 = 10;

/// How a GIF is made: its longer side and frames per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GifOptions {
    pub edge: u32,
    pub fps: u32,
}

impl GifOptions {
    pub fn validate(&self) -> Result<(), MediaError> {
        if !(MIN_GIF_EDGE..=MAX_GIF_EDGE).contains(&self.edge) || !(MIN_GIF_FPS..=MAX_GIF_FPS).contains(&self.fps) {
            return Err(MediaError::Unsupported("gif: the size or frame rate is not valid".into()));
        }
        Ok(())
    }

    /// Hundredths of a second each frame shows (what a GIF can say).
    fn hundredths(&self) -> u32 {
        (100.0 / self.fps as f64).round().max(2.0) as u32
    }

    pub(crate) fn delay(&self) -> Delay {
        Delay::from_numer_denom_ms(self.hundredths() * 10, 1)
    }

    /// The rate frames are really shown at (15 fps becomes 100 / 7), which frames are taken at.
    pub(crate) fn frame_rate(&self) -> f64 {
        100.0 / self.hundredths() as f64
    }
}

/// The size to decode a `w` x `h` (upright) video at for a GIF `edge` pixels on its longer side: the
/// reader scales down (cheap) as far as the cropped part still fills the GIF; never up. The crop
/// (`crop_w` x `crop_h`) is a share of the frame after the recipe's `rotate`, as in the editor.
pub(crate) fn decode_size(w: u32, h: u32, rotate: u16, crop_w: f64, crop_h: f64, edge: u32) -> (u32, u32) {
    let (rw, rh) = crate::edit::geometry::oriented_size(rotate, w, h);
    let cropped = (crop_w.clamp(0.01, 1.0) * rw as f64).max(crop_h.clamp(0.01, 1.0) * rh as f64);
    let scale = (edge as f64 / cropped.max(1.0)).min(1.0);
    (even(((w as f64 * scale).round() as u32).max(2)), even(((h as f64 * scale).round() as u32).max(2)))
}

/// Refuses a GIF longer than [`MAX_GIF_SECONDS`].
pub(crate) fn check_length(seconds: f64) -> Result<(), MediaError> {
    if seconds > MAX_GIF_SECONDS + 0.05 {
        return Err(MediaError::Unsupported(format!(
            "a GIF can be at most {} seconds long; keep a shorter part or a higher speed",
            MAX_GIF_SECONDS as u32
        )));
    }
    Ok(())
}

/// Writes the GIF of `edit` (with `gif` set) from `source` to `target`.
pub(crate) unsafe fn export(
    source: &Path,
    target: &Path,
    edit: &VideoEdit,
    gif: GifOptions,
    threads: usize,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<(), TranscodeError> {
    gif.validate().map_err(TranscodeError::Failed)?;
    let line = timeline(source);
    let reader = open_reader(source, true)?;
    let (video, _) = find_streams(&reader);
    let Some(video) = video else { return Err(failed("the file has no video Windows can read")) };
    reader.SetStreamSelection(ALL_STREAMS, false)?;
    reader.SetStreamSelection(video, true)?;
    let native = reader.GetNativeMediaType(video, 0)?;
    let src = SourceVideo::of(&native)?;
    let grid = FrameGrid { t0: line.t0, fps: line.fps(src.fps) };
    let parts = Parts::new(edit.parts().into_iter().map(|(s, e)| (grid.start_of(line.t0 + hns(s)), e.map(|e| grid.end_of(line.t0 + hns(e))))).collect());
    let total = parts.total(duration_of(&reader).map(|d| d + line.t0)).ok_or_else(|| failed("the length of the video is not known"))?;
    let seconds = total as f64 / HNS_PER_SECOND / edit.speed;
    check_length(seconds).map_err(TranscodeError::Failed)?;
    if parts.start(0) > line.t0 {
        if let Err(e) = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(parts.start(0))) {
            eprintln!("lumen: seek failed, reading forward: {e}");
        }
    }
    let (uw, uh, _) = src.upright();
    let (dw0, dh0) = decode_size(uw, uh, edit.recipe.rotate, edit.recipe.crop.w, edit.recipe.crop.h, gif.edge);
    let want = new_type(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
    want.SetUINT64(&MF_MT_FRAME_SIZE, pack(dw0, dh0))?;
    // An HDR video's frames are tone-mapped to SDR, as in the previews and Save frame.
    let hdr = crate::video_info::set_rgb_output(&reader, video, &native, &want)?;
    let decoded = reader.GetCurrentMediaType(video)?;
    let (dw, dh, _, geometry) = crate::video_edit::decoded_geometry(&decoded, &src, Some(gif.edge))?;
    let geometry = Geometry { max_edge: Some(gif.edge), ..geometry };

    let file = std::fs::File::create(target).map_err(|e| failed(format!("could not create the GIF: {e}")))?;
    crate::video_edit::hide(target);
    let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), QUANT_SPEED);
    encoder.set_repeat(Repeat::Infinite).map_err(|e| failed(format!("GIF: {e}")))?;
    let mut slots = Slots::new(gif.frame_rate());
    let slack = (HNS_PER_SECOND * 0.25 / grid.fps.max(1.0)) as i64;
    let mut frames = 0u32;
    let (mut sought, mut can_seek) = (0usize, true);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscodeError::Cancelled);
        }
        let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
        reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
        if let Some(sample) = sample {
            let saved = match parts.place(time, slack) {
                Place::In(saved) => saved,
                Place::After => break,
                Place::Before(i) => {
                    if flags & ENDOFSTREAM != 0 {
                        break;
                    }
                    // A long gap between parts is skipped by seeking (once per part), as the MP4
                    // export does, instead of decoding everything in between.
                    if can_seek && i > sought && parts.start(i) - time > hns(crate::video_edit::SEEK_GAP_S) {
                        sought = i;
                        if let Err(e) = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(parts.start(i))) {
                            eprintln!("lumen: seek to the next part failed, reading forward: {e}");
                            can_seek = false;
                        }
                    }
                    continue;
                }
            };
            let out_time = (saved as f64 / edit.speed) as i64;
            if slots.take(out_time).is_some() {
                let frame = crate::video_info::frame_of(&sample, dw, dh, hdr)?;
                let img = process(frame, &geometry, &edit.recipe, threads).map_err(TranscodeError::Failed)?;
                encoder.encode_frame(Frame::from_parts(img, 0, 0, gif.delay())).map_err(|e| failed(format!("GIF: {e}")))?;
                frames += 1;
                progress((saved as f64 / total.max(1) as f64).clamp(0.0, 1.0) as f32);
            }
        }
        if flags & ENDOFSTREAM != 0 {
            break;
        }
    }
    if frames == 0 {
        return Err(failed("there are no frames in that part of the video"));
    }
    drop(encoder); // flushes the file
    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_checked() {
        assert!(GifOptions { edge: 480, fps: 15 }.validate().is_ok());
        assert!(GifOptions { edge: 50, fps: 15 }.validate().is_err());
        assert!(GifOptions { edge: 480, fps: 60 }.validate().is_err());
        let parsed: GifOptions = serde_json::from_str(r#"{"edge":320,"fps":10}"#).unwrap();
        assert_eq!(parsed, GifOptions { edge: 320, fps: 10 });
    }

    #[test]
    fn frames_last_whole_hundredths() {
        assert_eq!(GifOptions { edge: 480, fps: 10 }.delay(), Delay::from_numer_denom_ms(100, 1));
        assert_eq!(GifOptions { edge: 480, fps: 15 }.delay(), Delay::from_numer_denom_ms(70, 1));
        assert_eq!(GifOptions { edge: 480, fps: 30 }.delay(), Delay::from_numer_denom_ms(30, 1));
        assert!((GifOptions { edge: 480, fps: 15 }.frame_rate() - 100.0 / 7.0).abs() < 1e-9);
    }

    #[test]
    fn frames_are_decoded_only_as_large_as_needed() {
        assert_eq!(decode_size(1920, 1080, 0, 1.0, 1.0, 480), (480, 270));
        // The left half is 960 x 1080: its longer side (the height) gets the 480.
        assert_eq!(decode_size(1920, 1080, 0, 0.5, 1.0, 480), (854, 480));
        // A small middle part keeps more pixels.
        assert_eq!(decode_size(1920, 1080, 0, 0.25, 0.25, 480), (1920, 1080));
        // Never enlarged.
        assert_eq!(decode_size(320, 180, 0, 1.0, 1.0, 480), (320, 180));
        // Turned to portrait (1080 x 1920), the top quarter is 1080 x 480: its width gets the 480,
        // so the GIF is 480 x 213 and not 270 x 120.
        let (dw, dh) = decode_size(1920, 1080, 90, 1.0, 0.25, 480);
        assert_eq!((dw, dh), (854, 480));
        let (pw, ph) = crate::edit::geometry::oriented_size(90, dw, dh);
        assert_eq!((pw, (ph as f64 * 0.25).round() as u32), (480, 214));
        assert_eq!(decode_size(1920, 1080, 270, 1.0, 0.25, 480), (854, 480));
        assert_eq!(decode_size(1920, 1080, 180, 1.0, 0.25, 480), (480, 270));
    }

    #[test]
    fn long_gifs_are_refused() {
        assert!(check_length(12.0).is_ok());
        assert!(check_length(30.0).is_ok());
        assert!(check_length(31.0).is_err());
    }
}
