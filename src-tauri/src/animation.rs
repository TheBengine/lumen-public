//! Animated GIF, WebP and APNG: frame timing and single composited frames, so the viewer can
//! pause an animation and step through it (the webview plays it otherwise).
//!
//! Frames come from the image crate's animation decoders, fully composited (disposal and blending
//! applied), so frame N looks exactly as it does while playing. There is no random access in these
//! formats: frame N is reached by decoding from the start, and the frames around it are kept (see
//! `image_view::serve_frame`) so stepping back and forth stays instant.
//!
//! No Tauri dependency.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use image::{AnimationDecoder, Frames, RgbaImage};
use serde::Serialize;

use crate::error::MediaError;

/// Frames read at most (a longer animation is cut there).
pub(crate) const MAX_FRAMES: u32 = 20_000;
/// Canvas pixels times frames decoded for the timing at most (about 40 s of decoding at worst).
const MAX_TOTAL_PIXELS: u64 = 8_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationInfo {
    pub frames: u32,
    /// Each frame's delay as stored, in milliseconds.
    pub delays_ms: Vec<u32>,
}

/// The frames of the animation at `path` (its content decides the format).
fn frames(path: &Path) -> Result<Frames<'static>, MediaError> {
    let format = crate::image_header::format_of(path)?;
    let reader = || -> Result<BufReader<File>, MediaError> { Ok(BufReader::new(File::open(path)?)) };
    let err = |e: image::ImageError| MediaError::Decode(format!("{format} animation: {e}"));
    match format {
        "gif" => Ok(image::codecs::gif::GifDecoder::new(reader()?).map_err(err)?.into_frames()),
        "webp" => {
            let d = image::codecs::webp::WebPDecoder::new(reader()?).map_err(err)?;
            if !d.has_animation() {
                return Err(MediaError::Unsupported("a still WebP has no frames".into()));
            }
            Ok(d.into_frames())
        }
        "png" => {
            let d = image::codecs::png::PngDecoder::new(reader()?).map_err(err)?;
            if !d.is_apng().map_err(err)? {
                return Err(MediaError::Unsupported("a still PNG has no frames".into()));
            }
            Ok(d.apng().map_err(err)?.into_frames())
        }
        other => Err(MediaError::Unsupported(format!("{other} is not an animation Lumen steps through"))),
    }
}

fn delay_ms(frame: &image::Frame) -> u32 {
    let (num, den) = frame.delay().numer_denom_ms();
    num.checked_div(den).unwrap_or(0)
}

/// Frame count and delays. Every frame is decoded once (the formats store no index).
pub fn animation_info(path: &Path) -> Result<AnimationInfo, MediaError> {
    let mut delays = Vec::new();
    let mut pixels = 0u64;
    for frame in frames(path)? {
        let frame = frame.map_err(|e| MediaError::Decode(format!("animation frame {}: {e}", delays.len() + 1)))?;
        let (w, h) = frame.buffer().dimensions();
        pixels += w as u64 * h as u64;
        delays.push(delay_ms(&frame));
        if delays.len() as u32 >= MAX_FRAMES || pixels > MAX_TOTAL_PIXELS {
            eprintln!("lumen: {} has more frames than are read; stopped at {}", path.display(), delays.len());
            break;
        }
    }
    if delays.is_empty() {
        return Err(MediaError::Decode("animation without frames".into()));
    }
    Ok(AnimationInfo { frames: delays.len() as u32, delays_ms: delays })
}

/// Decodes from the start through the end of `keep` and hands each frame in `keep` (inclusive) to
/// `out` with its index. Frames past the animation's end are simply not handed out.
pub(crate) fn decode_frames(path: &Path, keep: std::ops::RangeInclusive<u32>, mut out: impl FnMut(u32, RgbaImage)) -> Result<(), MediaError> {
    let last = (*keep.end()).min(MAX_FRAMES - 1);
    for (i, frame) in frames(path)?.enumerate() {
        let i = i as u32;
        if i > last {
            break;
        }
        let frame = frame.map_err(|e| MediaError::Decode(format!("animation frame {}: {e}", i + 1)))?;
        if keep.contains(&i) {
            out(i, frame.into_buffer());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{Delay, Frame, Rgba};

    /// A GIF of `n` 8 x 4 frames, frame i's left half a colour whose red channel is i * 10 (its
    /// right half transparent after the first frame), delays 40 ms.
    pub(crate) fn gif(path: &Path, n: u32) {
        let file = File::create(path).unwrap();
        let mut enc = image::codecs::gif::GifEncoder::new(file);
        enc.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
        let frames = (0..n).map(|i| {
            let img = RgbaImage::from_fn(8, 4, |x, _| if i > 0 && x >= 4 { Rgba([0, 0, 0, 0]) } else { Rgba([(i * 10) as u8, 100, 50, 255]) });
            Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(40, 1))
        });
        enc.encode_frames(frames).unwrap();
    }

    #[test]
    fn info_counts_frames_and_delays() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.gif");
        gif(&p, 5);
        let info = animation_info(&p).unwrap();
        assert_eq!(info.frames, 5);
        assert_eq!(info.delays_ms, vec![40; 5]);
    }

    #[test]
    fn frames_are_composited_and_kept_by_range() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.gif");
        gif(&p, 5);
        let mut got = Vec::new();
        decode_frames(&p, 2..=3, |i, img| got.push((i, *img.get_pixel(0, 0), img.dimensions()))).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, 2);
        assert_eq!(got[0].1[0], 20);
        assert_eq!(got[1].1[0], 30);
        // Every frame is the whole canvas, whatever part of it the file stores.
        assert_eq!(got[1].2, (8, 4));
        // Past the end.
        let mut none = 0;
        decode_frames(&p, 9..=9, |_, _| none += 1).unwrap();
        assert_eq!(none, 0);
    }

    #[test]
    fn stills_and_other_formats_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("still.png");
        RgbaImage::new(2, 2).save(&png).unwrap();
        assert!(matches!(animation_info(&png), Err(MediaError::Unsupported(_))));
        let jpg = dir.path().join("a.jpg");
        image::RgbImage::new(2, 2).save(&jpg).unwrap();
        assert!(matches!(animation_info(&jpg), Err(MediaError::Unsupported(_))));
        assert!(matches!(animation_info(&dir.path().join("gone.gif")), Err(MediaError::NotFound(_))));
    }
}
