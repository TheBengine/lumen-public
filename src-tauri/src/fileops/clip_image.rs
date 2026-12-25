//! Pictures on the Windows clipboard, as IrfanView and XnView do: "Copy image" puts the shown
//! photo as pixels (`CF_DIBV5` plus the registered `PNG` format, which keeps alpha) together with
//! the file itself (`CF_HDROP`), so Paint and Word get the picture and chat apps the file. Paste
//! takes a picture (a screenshot) and saves it as a PNG in the open folder.

use image::RgbaImage;

use super::clipboard::{encode_dropfiles, fetch, put, Open};
use crate::error::MediaError;

use std::path::PathBuf;

use windows::Win32::System::DataExchange::{EmptyClipboard, IsClipboardFormatAvailable, RegisterClipboardFormatW};

const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const CF_HDROP: u32 = 15;
/// `BITMAPV5HEADER` size.
const V5_LEN: usize = 124;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
/// A picture larger than this (either side) is not taken from or put on the clipboard.
pub const MAX_SIDE: u32 = 16_384;

fn png_format() -> u32 {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr())) }
}

/// A 32-bit `BITMAPV5HEADER` DIB (bottom-up BGRA, sRGB) of `img`.
pub fn encode_dibv5(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let mut out = Vec::with_capacity(V5_LEN + (w * h * 4) as usize);
    let u32le = |v: u32, o: &mut Vec<u8>| o.extend_from_slice(&v.to_le_bytes());
    u32le(V5_LEN as u32, &mut out); // bV5Size
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // positive: bottom-up, the most compatible
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    u32le(BI_BITFIELDS, &mut out);
    u32le(w * h * 4, &mut out); // size of the pixels
    u32le(2835, &mut out); // 72 dpi
    u32le(2835, &mut out);
    u32le(0, &mut out); // colours used
    u32le(0, &mut out); // important
    u32le(0x00FF_0000, &mut out); // red mask
    u32le(0x0000_FF00, &mut out); // green
    u32le(0x0000_00FF, &mut out); // blue
    u32le(0xFF00_0000, &mut out); // alpha
    u32le(0x7352_4742, &mut out); // LCS_sRGB
    out.extend_from_slice(&[0u8; 36]); // endpoints
    out.extend_from_slice(&[0u8; 12]); // gamma
    u32le(4, &mut out); // LCS_GM_IMAGES
    out.extend_from_slice(&[0u8; 12]); // profile data, size, reserved
    debug_assert_eq!(out.len(), V5_LEN);
    for y in (0..h).rev() {
        for x in 0..w {
            let [r, g, b, a] = img.get_pixel(x, y).0;
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    out
}

/// A clipboard DIB (`CF_DIB` or `CF_DIBV5`): 24 or 32 bits, plain or with the usual masks,
/// bottom-up or top-down. A 32-bit picture whose alpha is all zero (most programs) is opaque.
pub fn decode_dib(b: &[u8]) -> Result<RgbaImage, MediaError> {
    let bad = |why: &str| MediaError::Decode(format!("clipboard picture: {why}"));
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().expect("4 bytes")));
    let header = u32_at(0).ok_or_else(|| bad("too short"))? as usize;
    if !(40..=V5_LEN).contains(&header) || b.len() < header {
        return Err(bad("unknown header"));
    }
    let w = u32_at(4).ok_or_else(|| bad("too short"))? as i32;
    let h = u32_at(8).ok_or_else(|| bad("too short"))? as i32;
    let bits = b.get(14..16).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| bad("too short"))?;
    let compression = u32_at(16).ok_or_else(|| bad("too short"))?;
    let used_colours = u32_at(32).unwrap_or(0) as usize;
    if w <= 0 || h == 0 || w as u32 > MAX_SIDE || h.unsigned_abs() > MAX_SIDE {
        return Err(bad("unsupported size"));
    }
    if !matches!(bits, 24 | 32) {
        return Err(bad(&format!("{bits}-bit pictures are not supported")));
    }
    let mut offset = header;
    match compression {
        BI_RGB => {}
        BI_BITFIELDS if bits == 32 => {
            // The masks are at 40 either way: after a 40-byte header, inside a later one.
            if header == 40 {
                offset += 12;
            }
            let masks = (u32_at(40), u32_at(44), u32_at(48));
            if masks !=(Some(0x00FF_0000), Some(0x0000_FF00), Some(0x0000_00FF)) {
                return Err(bad("unusual colour masks"));
            }
        }
        _ => return Err(bad("compressed pictures are not supported")),
    }
    offset += used_colours * 4;
    let (w, rows) = (w as u32, h.unsigned_abs());
    let px = (bits / 8) as usize;
    let stride = (w as usize * px).div_ceil(4) * 4;
    let data = b.get(offset..offset + stride * rows as usize).ok_or_else(|| bad("pixels missing"))?;
    let mut img = RgbaImage::new(w, rows);
    let mut any_alpha = false;
    for row in 0..rows {
        let src = &data[row as usize * stride..];
        let y = if h > 0 { rows - 1 - row } else { row };
        for x in 0..w {
            let p = &src[x as usize * px..x as usize * px + px];
            let a = if px == 4 { p[3] } else { 255 };
            any_alpha |= px == 4 && a != 0;
            img.put_pixel(x, y, image::Rgba([p[2], p[1], p[0], a]));
        }
    }
    if px == 4 && !any_alpha {
        for p in img.pixels_mut() {
            p.0[3] = 255;
        }
    }
    Ok(img)
}

/// Puts `img` on the clipboard as a picture, with `file` as the file list.
pub fn set_image(img: &RgbaImage, file: &PathBuf) -> Result<(), MediaError> {
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| MediaError::Io(format!("could not encode the picture: {e}")))?;
    let dib = encode_dibv5(img);
    let _open = Open::acquire()?;
    // SAFETY: the clipboard is open.
    unsafe { EmptyClipboard() }.map_err(|e| MediaError::Io(format!("clipboard clear: {e}")))?;
    put(CF_DIBV5, &dib)?;
    if let Err(e) = put(png_format(), &png) {
        eprintln!("lumen: the PNG copy of the picture did not reach the clipboard: {e}");
    }
    if let Err(e) = put(CF_HDROP, &encode_dropfiles(std::slice::from_ref(file))) {
        eprintln!("lumen: the file did not reach the clipboard with its picture: {e}");
    }
    Ok(())
}

/// The picture on the clipboard, when it holds one and no files (files are pasted as files).
pub fn get_image() -> Result<Option<RgbaImage>, MediaError> {
    // SAFETY: plain Win32 queries.
    let has = |f: u32| unsafe { IsClipboardFormatAvailable(f) }.is_ok();
    if has(CF_HDROP) || !(has(png_format()) || has(CF_DIBV5) || has(CF_DIB)) {
        return Ok(None);
    }
    let _open = Open::acquire()?;
    if let Some(png) = fetch(png_format()) {
        match image::load_from_memory_with_format(&png, image::ImageFormat::Png) {
            Ok(img) if img.width() <= MAX_SIDE && img.height() <= MAX_SIDE => return Ok(Some(img.to_rgba8())),
            Ok(_) => return Err(MediaError::Unsupported("the picture on the clipboard is too large".into())),
            Err(e) => eprintln!("lumen: the clipboard's PNG could not be read, trying its bitmap: {e}"),
        }
    }
    for f in [CF_DIBV5, CF_DIB] {
        if let Some(dib) = fetch(f) {
            return decode_dib(&dib).map(Some);
        }
    }
    Ok(None)
}

/// "Pasted image 2026-11-26 143005.png".
pub fn pasted_name(s: &super::rename::Stamp) -> String {
    format!("Pasted image {:04}-{:02}-{:02} {:02}{:02}{:02}.png", s.y, s.mo, s.d, s.h, s.mi, s.s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RgbaImage {
        RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8 * 80, y as u8 * 100, 7, if x == 0 { 128 } else { 255 }]))
    }

    #[test]
    fn dibv5_roundtrip_keeps_pixels_and_alpha() {
        let img = sample();
        let dib = encode_dibv5(&img);
        assert_eq!(dib.len(), V5_LEN + 3 * 2 * 4);
        assert_eq!(decode_dib(&dib).unwrap(), img);
    }

    #[test]
    fn reads_24_bit_top_down_and_zero_alpha_bitmaps() {
        // 24-bit, top-down (negative height), 2x2, rows padded to 8 bytes.
        let mut b = vec![0u8; 40];
        b[0..4].copy_from_slice(&40u32.to_le_bytes());
        b[4..8].copy_from_slice(&2i32.to_le_bytes());
        b[8..12].copy_from_slice(&(-2i32).to_le_bytes());
        b[12..14].copy_from_slice(&1u16.to_le_bytes());
        b[14..16].copy_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]); // blue, green
        b.extend_from_slice(&[0, 0, 255, 9, 9, 9, 0, 0]); // red, grey
        let img = decode_dib(&b).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(img.get_pixel(0, 1).0, [255, 0, 0, 255]);

        // 32-bit plain with alpha all zero: opaque.
        let mut z = b[..40].to_vec();
        z[14..16].copy_from_slice(&32u16.to_le_bytes());
        z.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 1, 1, 1, 0]);
        assert!(decode_dib(&z).unwrap().pixels().all(|p| p.0[3] == 255));
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        assert!(decode_dib(&[1, 2, 3]).is_err());
        let mut dib = encode_dibv5(&sample());
        dib.truncate(V5_LEN + 4);
        assert!(decode_dib(&dib).is_err());
        let mut eight = encode_dibv5(&sample());
        eight[14..16].copy_from_slice(&8u16.to_le_bytes());
        assert!(decode_dib(&eight).is_err());
    }

    #[test]
    fn pasted_names_carry_the_time() {
        let s = super::super::rename::Stamp { y: 2026, mo: 11, d: 6, h: 9, mi: 5, s: 3 };
        assert_eq!(pasted_name(&s), "Pasted image 2026-11-06 090503.png");
    }
}
