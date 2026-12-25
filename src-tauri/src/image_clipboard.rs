//! A picture on the Windows clipboard (Ctrl+Shift+E in the viewer): the registered "PNG" format
//! (chat apps, browsers, Office keep transparency from it) and `CF_DIBV5` (32-bit BGRA with
//! alpha masks; Windows makes `CF_DIB` / `CF_BITMAP` from it for older programs).

use image::RgbaImage;

use crate::error::MediaError;
use crate::fileops::clipboard::{clip_err, put, Open};
use windows::Win32::System::DataExchange::{EmptyClipboard, RegisterClipboardFormatW};

const CF_DIBV5: u32 = 17;
const BITMAPV5HEADER_LEN: usize = 124;
const BI_BITFIELDS: u32 = 3;
/// 'sRGB'
const LCS_SRGB: u32 = 0x7352_4742;
const LCS_GM_IMAGES: u32 = 4;
/// Larger pictures are refused: a clipboard copy of them is several hundred MB in two formats.
pub(crate) const MAX_CLIPBOARD_PIXELS: u64 = 100_000_000;

pub(crate) fn fits_clipboard(w: u32, h: u32) -> bool {
    w as u64 * h as u64 <= MAX_CLIPBOARD_PIXELS
}

/// A packed `BITMAPV5HEADER` followed by bottom-up BGRA rows.
pub(crate) fn dib_v5(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let size = (w as usize) * (h as usize) * 4;
    let mut out = Vec::with_capacity(BITMAPV5HEADER_LEN + size);
    let u32le = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    u32le(&mut out, BITMAPV5HEADER_LEN as u32);
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // positive: bottom-up, as most readers expect
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    u32le(&mut out, BI_BITFIELDS);
    u32le(&mut out, size as u32);
    u32le(&mut out, 2835); // 72 dpi, in pixels per metre
    u32le(&mut out, 2835);
    u32le(&mut out, 0); // colours used
    u32le(&mut out, 0); // important colours
    u32le(&mut out, 0x00FF_0000); // red mask
    u32le(&mut out, 0x0000_FF00); // green
    u32le(&mut out, 0x0000_00FF); // blue
    u32le(&mut out, 0xFF00_0000); // alpha
    u32le(&mut out, LCS_SRGB);
    out.extend_from_slice(&[0u8; 36]); // endpoints (unused for sRGB)
    out.extend_from_slice(&[0u8; 12]); // gamma red, green, blue
    u32le(&mut out, LCS_GM_IMAGES);
    out.extend_from_slice(&[0u8; 12]); // profile data, profile size, reserved
    debug_assert_eq!(out.len(), BITMAPV5HEADER_LEN);
    let raw = img.as_raw();
    let stride = w as usize * 4;
    for y in (0..h as usize).rev() {
        for p in raw[y * stride..(y + 1) * stride].chunks_exact(4) {
            out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    out
}

fn png_format() -> u32 {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr())) }
}

/// Replaces the clipboard's contents with `img`.
pub fn set_image(img: &RgbaImage) -> Result<(), MediaError> {
    if !fits_clipboard(img.width(), img.height()) {
        return Err(MediaError::Unsupported(format!(
            "the picture is too large to copy ({} x {}); zoom in to copy a part",
            img.width(),
            img.height()
        )));
    }
    let png = crate::image_view::encode_png_fast(img)?;
    let dib = dib_v5(img);
    let _open = Open::acquire()?;
    // SAFETY: the clipboard is open.
    unsafe { EmptyClipboard() }.map_err(|e| clip_err("clear", e))?;
    put(png_format(), &png)?;
    put(CF_DIBV5, &dib)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn dib_is_bottom_up_bgra_with_a_v5_header() {
        let mut img = RgbaImage::from_pixel(3, 2, Rgba([0, 0, 0, 255]));
        img.put_pixel(0, 0, Rgba([10, 20, 30, 40])); // top-left
        img.put_pixel(2, 1, Rgba([1, 2, 3, 4])); // bottom-right
        let d = dib_v5(&img);
        assert_eq!(d.len(), 124 + 3 * 2 * 4);
        assert_eq!(u32::from_le_bytes(d[0..4].try_into().unwrap()), 124);
        assert_eq!(i32::from_le_bytes(d[4..8].try_into().unwrap()), 3);
        assert_eq!(i32::from_le_bytes(d[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(d[14..16].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(d[16..20].try_into().unwrap()), BI_BITFIELDS);
        assert_eq!(u32::from_le_bytes(d[52..56].try_into().unwrap()), 0xFF00_0000, "alpha mask");
        assert_eq!(u32::from_le_bytes(d[56..60].try_into().unwrap()), LCS_SRGB);
        // First stored row is the image's bottom row.
        let bottom_right = 124 + 2 * 4;
        assert_eq!(&d[bottom_right..bottom_right + 4], &[3, 2, 1, 4]);
        let top_left = 124 + 3 * 4;
        assert_eq!(&d[top_left..top_left + 4], &[30, 20, 10, 40]);
    }

    #[test]
    fn size_cap() {
        assert!(fits_clipboard(10_000, 10_000));
        assert!(!fits_clipboard(10_001, 10_000));
    }
}
